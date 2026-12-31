package tailnet

import (
	"bufio"
	"bytes"
	"context"
	"crypto/tls"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"time"
)

// 一次 POST 最多等这么久；接头断了 EasyTier 会自己重来。
const relaySendTimeout = 10 * time.Second

// openRelay 经 Komo 的公网地址开一条到家里接头点的连接。下行是 SSE，上行是一个接一个的 POST，
// 合起来就是 EasyTier 要的双向字节流。ctx 只管开的过程。
func (a *Account) openRelay(ctx context.Context, cookie string) (net.Conn, error) {
	transport := &http.Transport{DialContext: a.outside, TLSClientConfig: &tls.Config{RootCAs: a.roots}, ForceAttemptHTTP2: true}
	client := &http.Client{Transport: transport}
	live, hangUp := context.WithCancel(context.Background())
	giveUp := context.AfterFunc(ctx, hangUp)
	fail := func(err error) (net.Conn, error) {
		hangUp()
		transport.CloseIdleConnections()
		return nil, err
	}
	url := a.base.JoinPath("/v1/direct/relay").String()
	req, err := http.NewRequestWithContext(live, http.MethodGet, url, nil)
	if err != nil {
		return fail(err)
	}
	req.Header.Set("Cookie", cookie)
	req.Header.Set("Accept", "text/event-stream")
	resp, err := client.Do(req)
	if err != nil {
		return fail(err)
	}
	if resp.StatusCode != http.StatusOK {
		resp.Body.Close()
		return fail(fmt.Errorf("接头：%s", resp.Status))
	}
	events := bufio.NewReaderSize(resp.Body, 32<<10)
	id, err := nextData(events)
	if err != nil || !giveUp() {
		resp.Body.Close()
		return fail(errors.Join(err, ctx.Err()))
	}

	near, far := net.Pipe()
	stop := func() {
		hangUp()
		far.Close()
		transport.CloseIdleConnections()
	}
	go func() {
		defer stop()
		defer resp.Body.Close()
		for {
			data, err := nextData(events)
			if err != nil {
				return
			}
			raw, err := base64.StdEncoding.DecodeString(data)
			if err != nil {
				return
			}
			if _, err := far.Write(raw); err != nil {
				return
			}
		}
	}()
	chunks := make(chan []byte, 64)
	go func() {
		defer close(chunks)
		for {
			buf := make([]byte, 16<<10)
			n, err := far.Read(buf)
			if n > 0 {
				select {
				case chunks <- buf[:n]:
				case <-live.Done():
					return
				}
			}
			if err != nil {
				return
			}
		}
	}()
	go func() {
		defer stop()
		for chunk := range chunks {
			// 上一个 POST 在路上时攒下的一起发。
			for more := true; more; {
				select {
				case next, ok := <-chunks:
					chunk, more = append(chunk, next...), ok
				default:
					more = false
				}
			}
			if err := a.sendRelay(live, client, url+"/"+id, cookie, chunk); err != nil {
				return
			}
		}
	}()
	return near, nil
}

func (a *Account) sendRelay(ctx context.Context, client *http.Client, url, cookie string, data []byte) error {
	ctx, cancel := context.WithTimeout(ctx, relaySendTimeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, url, bytes.NewReader(data))
	if err != nil {
		return err
	}
	req.Header.Set("Cookie", cookie)
	req.Header.Set("Origin", a.base.Scheme+"://"+a.base.Host)
	req.Header.Set("Content-Type", "application/octet-stream")
	resp, err := client.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	_, _ = io.Copy(io.Discard, resp.Body)
	if resp.StatusCode != http.StatusNoContent {
		return fmt.Errorf("接头：%s", resp.Status)
	}
	return nil
}

// nextData 读下一帧的 data 行。
func nextData(events *bufio.Reader) (string, error) {
	for {
		line, err := events.ReadString('\n')
		if err != nil {
			return "", err
		}
		if data, ok := strings.CutPrefix(line, "data: "); ok {
			return strings.TrimSpace(data), nil
		}
	}
}
