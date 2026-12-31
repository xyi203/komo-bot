package tailnet

import (
	"context"
	"crypto/rand"
	"crypto/subtle"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
)

// Komo 的首页是一个几 KB 的壳，大得多的不是它。
const maxPage = 1 << 20

// 手机刚醒来时网络要过一会儿才通，请求最多等这么久。
const dialTimeout = 30 * time.Second

// localProxy 是给网页视图用的本机代理。怎么连到 Komo 由 connect 决定。
type localProxy struct {
	connect func(ctx context.Context, network, addr string) (net.Conn, error)

	mu       sync.Mutex
	target   string // 代理唯一肯连的 host:port，小写
	listener net.Listener
	addr     string // 上一次监听的地址；重开时先试同一个端口，网页视图就不用换代理
	password string
}

func newPassword() string {
	secret := make([]byte, 16)
	rand.Read(secret)
	return hex.EncodeToString(secret)
}

func (p *localProxy) close() {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.listener != nil {
		p.listener.Close()
	}
}

// SetTarget 指定代理肯连的那台 Komo，比如 "https://komo.example.com/"。
func (p *localProxy) SetTarget(raw string) error {
	u, err := url.Parse(raw)
	if err != nil {
		return err
	}
	if u.Scheme != "https" || u.Hostname() == "" {
		return errors.New("地址要以 https:// 开头")
	}
	port := u.Port()
	if port == "" {
		port = "443"
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	p.target = strings.ToLower(net.JoinHostPort(u.Hostname(), port))
	return nil
}

func (p *localProxy) dialTarget(ctx context.Context, network, addr string) (net.Conn, error) {
	p.mu.Lock()
	target := p.target
	p.mu.Unlock()
	if target == "" || subtle.ConstantTimeCompare([]byte(strings.ToLower(addr)), []byte(target)) != 1 {
		return nil, fmt.Errorf("代理只连 Komo，不连 %s", addr)
	}
	ctx, cancel := context.WithTimeout(ctx, dialTimeout)
	defer cancel()
	return p.connect(ctx, network, addr)
}

// ProxyInfo 是网页视图要用的本机代理。
type ProxyInfo struct {
	Host     string `json:"host"`
	Port     int    `json:"port"`
	Username string `json:"username"`
	Password string `json:"password"`
}

// Proxy 返回代理，没有或已经断掉就重开。
//
// App 退到后台一阵子，iOS 会收走监听的套接字，所以每次回到前台都要调一次。重开时尽量用回原来的端口。
func (p *localProxy) Proxy() (ProxyInfo, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.listener == nil || !p.alive() {
		if err := p.listen(); err != nil {
			return ProxyInfo{}, err
		}
	}
	tcp := p.listener.Addr().(*net.TCPAddr)
	return ProxyInfo{Host: tcp.IP.String(), Port: tcp.Port, Username: "komo", Password: p.password}, nil
}

func (p *localProxy) listen() error {
	if p.listener != nil {
		p.listener.Close()
		p.listener = nil
	}
	var (
		ln  net.Listener
		err = errors.New("还没有用过的端口")
	)
	if p.addr != "" {
		ln, err = net.Listen("tcp", p.addr)
	}
	if err != nil {
		if ln, err = net.Listen("tcp", "127.0.0.1:0"); err != nil {
			return err
		}
	}
	p.listener, p.addr = ln, ln.Addr().String()
	// 代理的连接要一直开着，只限制读请求头的时间。
	server := &http.Server{Handler: http.HandlerFunc(p.serveConnect), ReadHeaderTimeout: 10 * time.Second, ErrorLog: log.New(io.Discard, "", 0)}
	go server.Serve(ln)
	return nil
}

// alive 要等到代理的回话才算数：套接字被收走后，端口可能还连得上，只是没人应。
func (p *localProxy) alive() bool {
	conn, err := net.DialTimeout("tcp", p.addr, time.Second)
	if err != nil {
		return false
	}
	defer conn.Close()
	conn.SetDeadline(time.Now().Add(time.Second))
	if _, err := io.WriteString(conn, "OPTIONS * HTTP/1.1\r\nHost: komo\r\n\r\n"); err != nil {
		return false
	}
	reply := make([]byte, len("HTTP"))
	_, err = io.ReadFull(conn, reply)
	return err == nil && string(reply) == "HTTP"
}

func fetchPage(ctx context.Context, client *http.Client, raw string) (string, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, raw, nil)
	if err != nil {
		return "", err
	}
	req.Header.Set("Accept", "text/html")
	resp, err := client.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK || !strings.HasPrefix(resp.Header.Get("Content-Type"), "text/html") {
		return "", fmt.Errorf("首页不对：%s", resp.Status)
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, maxPage+1))
	if err != nil {
		return "", err
	}
	if len(body) > maxPage {
		return "", errors.New("首页太大")
	}
	return string(body), nil
}
