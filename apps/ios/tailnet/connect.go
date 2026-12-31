package tailnet

import (
	"crypto/subtle"
	"io"
	"net"
	"net/http"
	"strings"
)

// serveConnect 是 HTTP CONNECT 代理：核对口令，接到 [localProxy.SetTarget] 指定的那台 Komo，之后原样转发。
func (p *localProxy) serveConnect(w http.ResponseWriter, r *http.Request) {
	if !p.authorized(r) {
		w.Header().Set("Proxy-Authenticate", `Basic realm="komo"`)
		http.Error(w, "proxy password required", http.StatusProxyAuthRequired)
		return
	}
	if r.Method != http.MethodConnect {
		http.Error(w, "only CONNECT", http.StatusMethodNotAllowed)
		return
	}
	remote, err := p.dialTarget(r.Context(), "tcp", r.Host)
	if err != nil {
		http.Error(w, "cannot reach Komo", http.StatusBadGateway)
		return
	}
	defer remote.Close()
	client, buffered, err := http.NewResponseController(w).Hijack()
	if err != nil {
		return
	}
	defer client.Close()
	if _, err := io.WriteString(client, "HTTP/1.1 200 Connection established\r\n\r\n"); err != nil {
		return
	}
	done := make(chan struct{}, 2)
	go forward(remote, buffered.Reader, done)
	go forward(client, remote, done)
	<-done
	<-done
}

// forward 读完一头就只关另一头的写，剩下那个方向的数据还能走完。关不了一半的就整条关掉。
func forward(to net.Conn, from io.Reader, done chan<- struct{}) {
	_, err := io.Copy(to, from)
	if half, ok := to.(interface{ CloseWrite() error }); ok && err == nil {
		half.CloseWrite()
	} else {
		to.Close()
	}
	done <- struct{}{}
}

func (p *localProxy) authorized(r *http.Request) bool {
	// BasicAuth 只看 Authorization，代理的口令在 Proxy-Authorization 里，格式一样。
	header := http.Header{"Authorization": {strings.TrimSpace(r.Header.Get("Proxy-Authorization"))}}
	user, password, ok := (&http.Request{Header: header}).BasicAuth()
	return ok && user == "komo" && subtle.ConstantTimeCompare([]byte(password), []byte(p.password)) == 1
}
