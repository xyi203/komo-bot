// komo-tailscale 让 Komo 自己作为一台设备加入用户的 Tailscale 网络，电脑上不用装 Tailscale 应用。
//
// 它由 Gateway 拉起（crates/komo-gateway/src/tailscale/），只做接入：登录、https 证书、问清每个连接是哪个
// 账号，再把请求转给 Gateway 在回环地址上单独开的监听。放不放行由 Gateway 判断。
//
// 与 Gateway 说话只用标准输入输出：第一行标准输入是 config，之后标准输入一关就退出（Gateway 没了，它也不留）；
// 标准输出一行一个 status。密钥因此不出现在命令行和环境变量里。
package main

import (
	"bufio"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"io"
	"log"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/envknob"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tsnet"
)

type config struct {
	// Dir 放登录状态，只有本人能读。
	Dir      string `json:"dir"`
	Hostname string `json:"hostname"`
	// Target 是 Gateway 那个监听，如 http://127.0.0.1:5000。
	Target string `json:"target"`
	Secret string `json:"secret"`
	// Logout 为真时只注销这台设备，然后退出。
	Logout bool `json:"logout"`
	// PlainHTTP 只给测试用：自建的控制端不签证书。
	PlainHTTP bool `json:"plain_http"`
}

type status struct {
	// starting、sign_in、approval、https、certificate、ready、failed
	State   string `json:"state"`
	URL     string `json:"url,omitempty"`
	Name    string `json:"name,omitempty"`
	Login   string `json:"login,omitempty"`
	Message string `json:"message,omitempty"`
}

const (
	secretHeader = "Komo-Tailscale-Secret"
	loginHeader  = "Komo-Tailscale-Login"
	// 问不到开启 HTTPS 的专用链接时，让人去这一页自己开。
	dnsPage = "https://login.tailscale.com/admin/dns"
)

func main() {
	log.SetFlags(0)
	// 不往 Tailscale 上传运行日志。
	envknob.SetNoLogsNoSupport()

	input := bufio.NewReader(os.Stdin)
	line, err := input.ReadBytes('\n')
	if err != nil {
		log.Fatal("这个程序由 Komo 启动，不能单独运行")
	}
	var cfg config
	if err := json.Unmarshal(line, &cfg); err != nil {
		log.Fatalf("看不懂配置：%v", err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		_, _ = io.Copy(io.Discard, input)
		cancel()
	}()
	if err := run(ctx, cfg); err != nil && ctx.Err() == nil {
		report(status{State: "failed", Message: err.Error()})
		os.Exit(1)
	}
}

func run(ctx context.Context, cfg config) error {
	if err := os.MkdirAll(cfg.Dir, 0o700); err != nil {
		return err
	}
	server := &tsnet.Server{Dir: cfg.Dir, Hostname: cfg.Hostname, UserLogf: func(string, ...any) {}}
	report(status{State: "starting"})
	if err := server.Start(); err != nil {
		return err
	}
	defer server.Close()
	client, err := server.LocalClient()
	if err != nil {
		return err
	}
	if cfg.Logout {
		ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
		defer cancel()
		return client.Logout(ctx)
	}
	return follow(ctx, server, client, cfg)
}

// follow 看着登录状态走：每一步缺什么就报什么，齐了才开始接请求；之后登录过期也会再报 sign_in。
func follow(ctx context.Context, server *tsnet.Server, client *local.Client, cfg config) error {
	gate := &gate{client: client, cfg: cfg}
	served := make(chan error, 2)
	serving := false
	certified := ""
	consent := ""
	asked := time.Time{}
	for {
		st, err := client.StatusWithoutPeers(ctx)
		if err != nil {
			return err
		}
		now := describe(st)
		if now.State == "sign_in" && now.URL == "" {
			// 登录链接还没来。过期以后不会自己来，要一条新的。
			now.State = "starting"
			if time.Since(asked) > 30*time.Second {
				asked = time.Now()
				_ = client.StartLoginInteractive(ctx)
			}
		}
		if now.State == "ready" && !cfg.PlainHTTP {
			switch {
			case len(st.CertDomains) == 0:
				if consent == "" {
					consent = httpsPage(ctx, client)
				}
				now = status{State: "https", URL: consent, Login: now.Login}
			case certified != now.Name:
				report(status{State: "certificate", Name: now.Name, Login: now.Login})
				if _, _, err := client.CertPair(ctx, now.Name); err != nil {
					// 多半是网络或 Let's Encrypt 的限制，过一会儿再试。
					now = status{State: "certificate", Name: now.Name, Login: now.Login, Message: err.Error()}
				} else {
					certified = now.Name
				}
			}
		}
		if now.State == "ready" {
			gate.allow(now.Name)
			if !serving {
				if err := listen(server, client, gate, cfg, served); err != nil {
					return err
				}
				serving = true
			}
		} else {
			gate.allow("")
		}
		report(now)

		wait := time.Second
		switch now.State {
		case "ready":
			wait = 10 * time.Second
		case "certificate":
			wait = 30 * time.Second
		case "https":
			wait = 3 * time.Second
		}
		select {
		case <-ctx.Done():
			return nil
		case err := <-served:
			return err
		case <-time.After(wait):
		}
	}
}

func describe(st *ipnstate.Status) status {
	switch st.BackendState {
	case "NeedsLogin":
		return status{State: "sign_in", URL: st.AuthURL}
	case "NeedsMachineAuth":
		return status{State: "approval"}
	case "Running":
		if st.Self == nil || st.Self.DNSName == "" {
			return status{State: "starting"}
		}
		if st.Self.Tags != nil && st.Self.Tags.Len() > 0 {
			return status{State: "failed", Message: "这台设备在 Tailscale 里被加了标签（tag），不再属于某个账号，认不出谁是本人"}
		}
		user, ok := st.User[st.Self.UserID]
		if !ok || user.LoginName == "" {
			return status{State: "starting"}
		}
		return status{State: "ready", Name: strings.ToLower(strings.TrimSuffix(st.Self.DNSName, ".")), Login: user.LoginName}
	default:
		return status{State: "starting"}
	}
}

func httpsPage(ctx context.Context, client *local.Client) string {
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	if info, err := client.QueryFeature(ctx, "serve"); err == nil && !info.Complete && strings.HasPrefix(info.URL, "https://") {
		return info.URL
	}
	return dnsPage
}

func listen(server *tsnet.Server, client *local.Client, gate *gate, cfg config, served chan<- error) error {
	plain, err := server.Listen("tcp", ":80")
	if err != nil {
		return err
	}
	if cfg.PlainHTTP {
		go func() { served <- httpServer(gate).Serve(plain) }()
		return nil
	}
	secure, err := server.Listen("tcp", ":443")
	if err != nil {
		return err
	}
	site := httpServer(gate)
	site.TLSConfig = &tls.Config{GetCertificate: client.GetCertificate}
	// 走 ServeTLS 才有 HTTP/2：网页同时开着几条事件流，HTTP/1.1 会撞上浏览器的连接数上限。
	go func() { served <- site.ServeTLS(secure, "", "") }()
	go func() { served <- httpServer(http.HandlerFunc(gate.redirect)).Serve(plain) }()
	return nil
}

func httpServer(handler http.Handler) *http.Server {
	return &http.Server{
		Handler:           handler,
		ReadHeaderTimeout: 20 * time.Second,
		ErrorLog:          log.New(io.Discard, "", 0),
	}
}

type whoIs interface {
	WhoIs(ctx context.Context, remoteAddr string) (*apitype.WhoIsResponse, error)
}

// gate 给每个请求标上来人的账号，转给 Gateway。
type gate struct {
	client whoIs
	cfg    config
	once   sync.Once
	proxy  *httputil.ReverseProxy

	mu   sync.Mutex
	name string
}

// allow 记下现在的名字；空的表示暂时不接请求。
func (g *gate) allow(name string) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.name = name
}

func (g *gate) current() string {
	g.mu.Lock()
	defer g.mu.Unlock()
	return g.name
}

type loginKey struct{}

func (g *gate) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if g.current() == "" {
		http.Error(w, "Komo is not ready", http.StatusServiceUnavailable)
		return
	}
	g.once.Do(g.build)
	login := ""
	if who, err := g.client.WhoIs(r.Context(), r.RemoteAddr); err == nil && who.Node != nil && !who.Node.IsTagged() && who.UserProfile != nil {
		login = who.UserProfile.LoginName
	}
	g.proxy.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), loginKey{}, login)))
}

func (g *gate) build() {
	target, err := url.Parse(g.cfg.Target)
	if err != nil {
		target = &url.URL{Scheme: "http", Host: "invalid"}
	}
	g.proxy = &httputil.ReverseProxy{
		// 不走系统代理：目标是本机，走了代理就把密钥送出去了。
		Transport: &http.Transport{Proxy: nil, DisableCompression: true, MaxIdleConnsPerHost: 16, IdleConnTimeout: time.Minute},
		ErrorLog:  log.New(io.Discard, "", 0),
		Rewrite: func(r *httputil.ProxyRequest) {
			r.SetURL(target)
			r.Out.Host = r.In.Host
			// 来人自己写的这些头一律不算数，下划线写法也算。
			for name := range r.Out.Header {
				if strings.HasPrefix(strings.ToLower(strings.ReplaceAll(name, "_", "-")), "komo-tailscale-") {
					delete(r.Out.Header, name)
				}
			}
			r.Out.Header.Set(secretHeader, g.cfg.Secret)
			if login, _ := r.In.Context().Value(loginKey{}).(string); login != "" {
				r.Out.Header.Set(loginHeader, login)
			}
		},
		ErrorHandler: func(w http.ResponseWriter, r *http.Request, err error) {
			if !errors.Is(err, context.Canceled) {
				w.WriteHeader(http.StatusBadGateway)
			}
		},
	}
}

// redirect 把 http 引到 https 的正式名字上。
func (g *gate) redirect(w http.ResponseWriter, r *http.Request) {
	name := g.current()
	if name == "" {
		http.Error(w, "Komo is not ready", http.StatusServiceUnavailable)
		return
	}
	http.Redirect(w, r, "https://"+name+r.URL.RequestURI(), http.StatusFound)
}

var last status

// report 只在变了的时候写一行。只有主流程调用。
func report(now status) {
	if now == last {
		return
	}
	last = now
	line, err := json.Marshal(now)
	if err == nil {
		_, _ = os.Stdout.Write(append(line, '\n'))
	}
}
