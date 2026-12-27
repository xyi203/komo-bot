package tailnet

import (
	"crypto/tls"
	"encoding/json"
	"io"
	"log"
	"net/http"
	"net/http/httputil"
	"strings"
	"time"
)

// Forward 把请求转给 [Node.SetTarget] 指定的那台 Komo，给不能用 SOCKS5 的客户端（桌面端主进程）用。
//
// 谁能调它由外层核对；本机的凭据不会带给对面。对面靠 Tailscale 账号认人，Origin 写成它自己的源，与浏览器直接打开时一样。
func (n *Node) Forward() http.Handler {
	return &httputil.ReverseProxy{
		Transport: &http.Transport{
			DialContext:     n.dialTarget,
			TLSClientConfig: &tls.Config{RootCAs: n.roots},
			// 自己给了拨号函数就不会自动用 HTTP/2；事件流多，要它。
			ForceAttemptHTTP2: true,
			// 电脑睡过一觉，旧连接已经断了却没人知道：定时探一下，事件流才会重连。
			HTTP2:              &http.HTTP2Config{SendPingTimeout: 15 * time.Second, PingTimeout: 10 * time.Second},
			IdleConnTimeout:    time.Minute,
			DisableCompression: true,
		},
		ErrorLog: log.New(io.Discard, "", 0),
		Rewrite: func(r *httputil.ProxyRequest) {
			n.mu.Lock()
			host := strings.TrimSuffix(n.target, ":443")
			n.mu.Unlock()
			r.Out.URL.Scheme, r.Out.URL.Host, r.Out.Host = "https", host, host
			r.Out.Header.Del("Authorization")
			r.Out.Header.Set("Origin", "https://"+host)
		},
		ErrorHandler: func(w http.ResponseWriter, _ *http.Request, err error) {
			w.Header().Set("Content-Type", "application/json; charset=utf-8")
			w.WriteHeader(http.StatusBadGateway)
			json.NewEncoder(w).Encode(map[string]any{"error": map[string]string{"code": "internal", "message": err.Error()}})
		},
	}
}
