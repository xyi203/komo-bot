// Package tailnet 是 iPhone 与安卓 App 里内置的 Tailscale：App 自己作为一台设备加入操作者的网络，不建系统 VPN。
//
// 网页视图的流量经 [Node.Proxy] 给出的本机代理出去：iPhone 用 SOCKS5，安卓用 HTTP CONNECT
// （安卓的网页视图不会给 SOCKS5 交口令）。代理只肯连 [Node.SetTarget] 指定的那台 Komo，
// 而且要口令：本机回环地址别的 App 也连得到，不能让它们借道进操作者的网络。
package tailnet

import (
	"context"
	"crypto/rand"
	"crypto/subtle"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"os"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/envknob"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/net/socks5"
	"tailscale.com/tsnet"
)

// 找 Komo 时每台设备最多等这么久；离线或没开 443 的设备靠它收场。
const probeTimeout = 6 * time.Second

// App 先开网页、后连上网：连上之前来的请求最多等这么久，不马上说连不上。
const dialTimeout = 30 * time.Second

// Komo 的首页是一个几 KB 的壳，大得多的不是它。
const maxPage = 1 << 20

// Config 是启动设备要的东西。ControlURL、CAFile 只给测试用。
type Config struct {
	Dir        string `json:"dir"`
	Hostname   string `json:"hostname"`
	ControlURL string `json:"control_url,omitempty"`
	// CAFile 是找 Komo 时认的根证书，空的就用系统的。
	CAFile string `json:"ca_file,omitempty"`
	// HTTPProxy 让 [Node.Proxy] 开 HTTP CONNECT 代理，不开 SOCKS5。
	HTTPProxy bool `json:"http_proxy,omitempty"`
}

// Node 是 App 在 tailnet 里的那台设备。
type Node struct {
	srv *tsnet.Server
	lc  *local.Client
	// http 是代理用 HTTP CONNECT，不用 SOCKS5。
	http bool
	// roots 只在测试里设；正式用系统的根证书。
	roots *x509.CertPool

	mu       sync.Mutex
	target   string // 代理唯一肯连的 host:port，小写
	listener net.Listener
	addr     string // 上一次监听的地址；重开时先试同一个端口，网页视图就不用换代理
	password string
}

// Start 启动设备。只有第一次要登录；登录状态存在 cfg.Dir。
func Start(cfg Config) (*Node, error) {
	if err := os.MkdirAll(cfg.Dir, 0o700); err != nil {
		return nil, err
	}
	if runtime.GOOS == "android" {
		// 安卓上它默认要写的几个目录 App 都进不去，找不到就直接崩溃。
		os.Setenv("TS_LOGS_DIR", cfg.Dir)
	}
	// 不把运行日志传给 Tailscale。
	envknob.SetNoLogsNoSupport()
	var roots *x509.CertPool
	if cfg.CAFile != "" {
		pem, err := os.ReadFile(cfg.CAFile)
		if err != nil {
			return nil, err
		}
		roots = x509.NewCertPool()
		roots.AppendCertsFromPEM(pem)
	}
	srv := &tsnet.Server{Dir: cfg.Dir, Hostname: cfg.Hostname, ControlURL: cfg.ControlURL, UserLogf: func(string, ...any) {}}
	if err := srv.Start(); err != nil {
		srv.Close()
		return nil, err
	}
	lc, err := srv.LocalClient()
	if err != nil {
		srv.Close()
		return nil, err
	}
	secret := make([]byte, 16)
	if _, err := rand.Read(secret); err != nil {
		srv.Close()
		return nil, err
	}
	return &Node{srv: srv, lc: lc, http: cfg.HTTPProxy, roots: roots, password: hex.EncodeToString(secret)}, nil
}

func (n *Node) Close() error {
	n.mu.Lock()
	if n.listener != nil {
		n.listener.Close()
	}
	n.mu.Unlock()
	return n.srv.Close()
}

// Status 是登录进行到哪一步。
type Status struct {
	// State 是 "starting"、"signed_out"、"needs_approval"（tailnet 要管理员批准新设备）或 "ready"。
	State string `json:"state"`
	// AuthURL 是要在浏览器里打开的登录地址，只在 signed_out 时可能有。
	AuthURL string `json:"auth_url,omitempty"`
	Login   string `json:"login,omitempty"`
}

func (n *Node) Status(ctx context.Context) (Status, error) {
	st, err := n.lc.StatusWithoutPeers(ctx)
	if err != nil {
		return Status{}, err
	}
	out := Status{State: "starting"}
	switch st.BackendState {
	case ipn.Running.String():
		out.State = "ready"
		if st.Self != nil {
			out.Login = st.User[st.Self.UserID].LoginName
		}
	case ipn.NeedsLogin.String():
		out.State, out.AuthURL = "signed_out", st.AuthURL
	case ipn.NeedsMachineAuth.String():
		out.State = "needs_approval"
	}
	return out, nil
}

// Login 要一个新的登录地址，过一会儿出现在 [Status.AuthURL] 里。登录到期之后要调它。
func (n *Node) Login(ctx context.Context) error { return n.lc.StartLoginInteractive(ctx) }

// Logout 把这台设备从 tailnet 里退出，删掉存下的登录状态，并关掉 n；要再用就重新 [Start]。
//
// 不留着 n 接着用：退出会把设置清空，再登录时设备名和控制服务器都不对了。
func (n *Node) Logout(ctx context.Context) error {
	// 没网时服务器那边退不掉，本机照样清干净；那台设备要到 Tailscale 后台去删。
	n.lc.Logout(ctx)
	n.Close()
	return os.RemoveAll(n.srv.Dir)
}

// Computer 是一台跑着 Komo 的电脑。
type Computer struct {
	Name string `json:"name"`
	URL  string `json:"url"`
}

// Find 在同一个账号名下的在线设备里找 Komo：`/healthz` 答得出协议版本的就是。
func (n *Node) Find(ctx context.Context) ([]Computer, error) {
	st, err := n.lc.Status(ctx)
	if err != nil {
		return nil, err
	}
	client := n.httpClient()
	defer client.CloseIdleConnections()
	var (
		wg    sync.WaitGroup
		mu    sync.Mutex
		found = []Computer{}
	)
	for _, host := range candidates(st) {
		wg.Go(func() {
			if !isKomo(ctx, client, "https://"+host) {
				return
			}
			name, _, _ := strings.Cut(host, ".")
			mu.Lock()
			defer mu.Unlock()
			found = append(found, Computer{Name: name, URL: "https://" + host + "/"})
		})
	}
	wg.Wait()
	slices.SortFunc(found, func(a, b Computer) int { return strings.Compare(a.Name, b.Name) })
	return found, nil
}

func (n *Node) httpClient() *http.Client {
	return &http.Client{
		Timeout:   probeTimeout,
		Transport: &http.Transport{DialContext: n.srv.Dial, TLSClientConfig: &tls.Config{RootCAs: n.roots}},
		// 被转去登录页的不是能直接用的 Komo。
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
}

// candidates 是同一个账号的在线设备。带标签的设备不属于任何人，别人共享过来的设备账号不同，都不算。
func candidates(st *ipnstate.Status) []string {
	var hosts []string
	if st.Self == nil {
		return hosts
	}
	for _, peer := range st.Peer {
		if !peer.Online || peer.UserID != st.Self.UserID || (peer.Tags != nil && peer.Tags.Len() > 0) {
			continue
		}
		if host := strings.TrimSuffix(peer.DNSName, "."); host != "" {
			hosts = append(hosts, host)
		}
	}
	slices.Sort(hosts)
	return hosts
}

func isKomo(ctx context.Context, client *http.Client, base string) bool {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, base+"/healthz", nil)
	if err != nil {
		return false
	}
	resp, err := client.Do(req)
	if err != nil {
		return false
	}
	defer resp.Body.Close()
	var health struct {
		ProtocolVersion *int `json:"protocol_version"`
	}
	err = json.NewDecoder(io.LimitReader(resp.Body, 64<<10)).Decode(&health)
	return resp.StatusCode == http.StatusOK && err == nil && health.ProtocolVersion != nil
}

// SetTarget 指定代理肯连的那台 Komo，比如 "https://yis-macbook-komo.example.ts.net/"。
func (n *Node) SetTarget(raw string) error {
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
	n.mu.Lock()
	defer n.mu.Unlock()
	n.target = strings.ToLower(net.JoinHostPort(u.Hostname(), port))
	return nil
}

func (n *Node) dialTarget(ctx context.Context, network, addr string) (net.Conn, error) {
	n.mu.Lock()
	target := n.target
	n.mu.Unlock()
	if target == "" || subtle.ConstantTimeCompare([]byte(strings.ToLower(addr)), []byte(target)) != 1 {
		return nil, fmt.Errorf("代理只连 Komo，不连 %s", addr)
	}
	// SOCKS5 那边给的 ctx 只有 5 秒，不够等到连上网。
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), dialTimeout)
	defer cancel()
	if err := n.awaitStarted(ctx); err != nil {
		return nil, err
	}
	return n.srv.Dial(ctx, network, addr)
}

// awaitStarted 等过刚启动的那一小段：那时 tsnet 的 Dial 会直接报错，之后的“正在连”它自己会等。
func (n *Node) awaitStarted(ctx context.Context) error {
	for {
		st, err := n.lc.StatusWithoutPeers(ctx)
		if err != nil {
			return err
		}
		if st.BackendState != ipn.NoState.String() {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(50 * time.Millisecond):
		}
	}
}

// Page 取 Komo 的首页，App 存着，下次打开不用等连上网就能显示。
func (n *Node) Page(ctx context.Context, raw string) (string, error) {
	client := n.httpClient()
	defer client.CloseIdleConnections()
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
func (n *Node) Proxy() (ProxyInfo, error) {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.listener == nil || !n.alive() {
		if err := n.listen(); err != nil {
			return ProxyInfo{}, err
		}
	}
	tcp := n.listener.Addr().(*net.TCPAddr)
	return ProxyInfo{Host: tcp.IP.String(), Port: tcp.Port, Username: "komo", Password: n.password}, nil
}

func (n *Node) listen() error {
	if n.listener != nil {
		n.listener.Close()
		n.listener = nil
	}
	var (
		ln  net.Listener
		err = errors.New("还没有用过的端口")
	)
	if n.addr != "" {
		ln, err = net.Listen("tcp", n.addr)
	}
	if err != nil {
		if ln, err = net.Listen("tcp", "127.0.0.1:0"); err != nil {
			return err
		}
	}
	n.listener, n.addr = ln, ln.Addr().String()
	if n.http {
		// 代理的连接要一直开着，只限制读请求头的时间。
		server := &http.Server{Handler: http.HandlerFunc(n.serveConnect), ReadHeaderTimeout: 10 * time.Second, ErrorLog: log.New(io.Discard, "", 0)}
		go server.Serve(ln)
		return nil
	}
	server := &socks5.Server{Logf: func(string, ...any) {}, Dialer: n.dialTarget, Username: "komo", Password: n.password}
	go server.Serve(ln)
	return nil
}

// alive 要等到代理的回话才算数：套接字被收走后，端口可能还连得上，只是没人应。
func (n *Node) alive() bool {
	conn, err := net.DialTimeout("tcp", n.addr, time.Second)
	if err != nil {
		return false
	}
	defer conn.Close()
	conn.SetDeadline(time.Now().Add(time.Second))
	hello, want := "\x05\x01\x02", "\x05\x02"
	if n.http {
		hello, want = "OPTIONS * HTTP/1.1\r\nHost: komo\r\n\r\n", "HTTP"
	}
	if _, err := io.WriteString(conn, hello); err != nil {
		return false
	}
	reply := make([]byte, len(want))
	_, err = io.ReadFull(conn, reply)
	return err == nil && string(reply) == want
}

// Resume 在 App 回到前台时调：后台时系统可能收走 UDP 套接字、网络也可能换过，重绑并重新探路。
func (n *Node) Resume(ctx context.Context) error {
	return errors.Join(n.lc.DebugAction(ctx, "rebind"), n.lc.DebugAction(ctx, "restun"))
}
