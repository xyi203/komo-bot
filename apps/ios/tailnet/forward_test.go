package tailnet

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

// 桌面端走的那条路：对面看到的是它自己的 Host 和 Origin，看不到本机的口令；事件流边到边转。
func TestForward(t *testing.T) {
	net := newSimnet(t)
	mux := http.NewServeMux()
	mux.HandleFunc("POST /echo", func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		fmt.Fprintf(w, "%s|%s|%s|%s|%s", r.Host, r.Header.Get("Origin"), r.Header.Get("Authorization"), r.Proto, body)
	})
	mux.HandleFunc("GET /events", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		fmt.Fprint(w, "data: 1\n\n")
		w.(http.Flusher).Flush()
		<-r.Context().Done()
	})
	net.computer(t, "mac-komo", mux)
	mac := net.phone(t)
	waitFor(t, "联网", func() bool { return status(t, mac).State == "ready" })
	front := httptest.NewServer(mac.Forward())
	t.Cleanup(front.Close)

	// 没选电脑时哪儿也不连。
	resp, err := http.Get(front.URL + "/healthz")
	must(t, err)
	resp.Body.Close()
	if resp.StatusCode != http.StatusBadGateway {
		t.Fatalf("没选电脑时回了 %d", resp.StatusCode)
	}

	must(t, mac.SetTarget("https://mac-komo."+domain+"/"))
	host := "mac-komo." + domain
	want := host + "|https://" + host + "||HTTP/1.1|hi"
	var got string
	waitFor(t, "转到对面", func() bool {
		req, _ := http.NewRequest(http.MethodPost, front.URL+"/echo", strings.NewReader("hi"))
		req.Header.Set("Authorization", "Bearer local-secret")
		req.Header.Set("Origin", "app://komo")
		resp, err := http.DefaultClient.Do(req)
		must(t, err)
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		got = string(body)
		return resp.StatusCode == http.StatusOK
	})
	if got != want {
		t.Fatalf("对面看到 %q，应该是 %q", got, want)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	req, _ := http.NewRequestWithContext(ctx, http.MethodGet, front.URL+"/events", nil)
	resp, err = http.DefaultClient.Do(req)
	must(t, err)
	defer resp.Body.Close()
	first := make([]byte, 9)
	if _, err := io.ReadFull(resp.Body, first); err != nil || string(first) != "data: 1\n\n" {
		t.Fatalf("事件流第一条是 %q、%v", first, err)
	}
}
