// Package tailnet 是 iPhone 与安卓 App 的联网部分：用账号登录以后，在公网和 EasyTier 直连之间选路（docs/clients.md §5）。
//
// 网页视图的流量经 [Account.Proxy] 给出的本机 HTTP CONNECT 代理出去。代理只肯连那台 Komo，而且要口令：
// 本机回环地址别的 App 也连得到，不能让它们借道。
package tailnet

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"sync"
	"time"
)

// 问一次 Komo 最多等这么久。
const probeTimeout = 6 * time.Second

// Account 是用账号登录的 Komo：网页视图照常打开 Komo 的公网地址，本机代理在底下选路。
// EasyTier 直连通了就走直连，不通就走公网，对网页来说一直是同一个地址。
type Account struct {
	localProxy
	base  *url.URL
	roots *x509.CertPool
	// outside 走公网连，测试里换掉。
	outside func(ctx context.Context, network, addr string) (net.Conn, error)

	state  sync.Mutex
	cookie string
	cancel context.CancelFunc
	// linking 是手里有一条在用、或正在打洞的直连；没有就是在等下一次重试，或者 Komo 没开直连。
	linking bool
	path    *path
	// public 是走公网的连接，直连通了以后闲下来的就断开，让网页重连到直连上。
	public map[*tracked]struct{}
}

// AccountConfig 是 [OpenAccount] 要的东西。CAFile 只给测试用。
type AccountConfig struct {
	URL    string `json:"url"`
	CAFile string `json:"ca_file,omitempty"`
}

// OpenAccount 不连网，马上返回。
func OpenAccount(cfg AccountConfig) (*Account, error) {
	roots, err := loadRoots(cfg.CAFile)
	if err != nil {
		return nil, err
	}
	a := &Account{roots: roots, outside: (&net.Dialer{}).DialContext, public: map[*tracked]struct{}{}, localProxy: localProxy{password: newPassword()}}
	if err := a.SetTarget(cfg.URL); err != nil {
		return nil, err
	}
	a.base, _ = url.Parse(cfg.URL)
	a.connect = a.dial
	return a, nil
}

// loadRoots 读测试用的根证书；没给就用系统的。
func loadRoots(file string) (*x509.CertPool, error) {
	if file == "" {
		return nil, nil
	}
	pem, err := os.ReadFile(file)
	if err != nil {
		return nil, err
	}
	roots := x509.NewCertPool()
	roots.AppendCertsFromPEM(pem)
	return roots, nil
}

func (a *Account) Close() {
	a.SignedIn("")
	a.localProxy.close()
}

// IsKomo 看这个地址是不是 Komo。
func (a *Account) IsKomo(ctx context.Context) bool {
	client := a.client(a.dial)
	defer client.CloseIdleConnections()
	return isKomo(ctx, client, a.base.Scheme+"://"+a.base.Host)
}

// NewAddress 是 Komo 说自己换到了的公开地址，没换就是空的。
// 新地址那头要答得出来、而且是同一个 Komo 才算，免得服务器上填错了把 App 带到打不开的地方。
func (a *Account) NewAddress(ctx context.Context) string {
	client := a.client(a.dial)
	defer client.CloseIdleConnections()
	here := askHealth(ctx, client, a.base.Scheme+"://"+a.base.Host)
	if here == nil {
		return ""
	}
	next, err := url.Parse(here.PublicURL)
	if err != nil || next.Scheme != "https" || next.Host == "" || next.Host == a.base.Host {
		return ""
	}
	address := "https://" + next.Host
	outside := a.client(a.outside)
	defer outside.CloseIdleConnections()
	there := askHealth(ctx, outside, address)
	if there == nil || there.InstanceID != here.InstanceID {
		return ""
	}
	return address + "/"
}

// Page 取首页，App 存着。
func (a *Account) Page(ctx context.Context) (string, error) {
	client := a.client(a.dial)
	defer client.CloseIdleConnections()
	return fetchPage(ctx, client, a.base.String())
}

func (a *Account) client(dial func(context.Context, string, string) (net.Conn, error)) *http.Client {
	return &http.Client{
		Timeout:       probeTimeout,
		Transport:     &http.Transport{DialContext: dial, TLSClientConfig: &tls.Config{RootCAs: a.roots}, ForceAttemptHTTP2: true},
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
}

// SignedIn 在网页的登录 cookie 变了、App 回到前台时调：去要直连用的配置，在后台连。
// 空的是退出登录，断开直连。cookie 没变、直连也还在就什么都不做。
func (a *Account) SignedIn(cookie string) {
	a.state.Lock()
	defer a.state.Unlock()
	if cookie == a.cookie && a.linking {
		return
	}
	a.restart(cookie)
}

// Pause 在 App 退到后台时调：收起直连，省电；反正 iOS 过几秒也会收走套接字。
// 回到前台再 SignedIn 就接着连。
func (a *Account) Pause() {
	a.state.Lock()
	defer a.state.Unlock()
	a.stop()
}

// NetworkMoved 在系统换了默认网络时调：旧的直连走的是旧网络，重新来。
func (a *Account) NetworkMoved() {
	a.state.Lock()
	defer a.state.Unlock()
	if a.cancel != nil {
		a.restart(a.cookie)
	}
}

func (a *Account) stop() {
	a.linking = false
	if a.cancel != nil {
		a.cancel()
		a.cancel = nil
	}
	if a.path != nil {
		// 关连接可能要等，别占着锁。
		go a.path.closeAll()
		a.path = nil
	}
}

func (a *Account) restart(cookie string) {
	a.stop()
	a.cookie = cookie
	if cookie == "" {
		return
	}
	ctx, cancel := context.WithCancel(context.Background())
	a.cancel, a.linking = cancel, true
	go a.keepDirect(ctx, cookie)
}

// Direct 说现在是不是走直连。
func (a *Account) Direct() bool { return a.current() != nil }

func (a *Account) current() *path {
	a.state.Lock()
	defer a.state.Unlock()
	return a.path
}

// use 开始走这条直连。ctx 已经结束的是上一轮留下的，不算。
func (a *Account) use(ctx context.Context, route *path) {
	a.state.Lock()
	defer a.state.Unlock()
	if ctx.Err() == nil {
		a.path = route
	}
}

// drop 不再走这条直连，上面的连接都断开，网页会自己重连到公网。
func (a *Account) drop(route *path) {
	a.state.Lock()
	if a.path == route {
		a.path = nil
	}
	a.state.Unlock()
	route.closeAll()
}

func (a *Account) dial(ctx context.Context, network, addr string) (net.Conn, error) {
	if path := a.current(); path != nil {
		quick, cancel := context.WithTimeout(ctx, directDialTimeout)
		conn, err := path.dial(quick)
		cancel()
		if err == nil {
			return conn, nil
		}
	}
	conn, err := a.outside(ctx, network, addr)
	if err != nil {
		return nil, err
	}
	return a.track(conn), nil
}

// tracked 记着一条公网连接上次有动静是什么时候。
type tracked struct {
	net.Conn
	account *Account
	mu      sync.Mutex
	last    time.Time
}

func (a *Account) track(conn net.Conn) net.Conn {
	t := &tracked{Conn: conn, account: a, last: time.Now()}
	a.state.Lock()
	a.public[t] = struct{}{}
	a.state.Unlock()
	return t
}

func (t *tracked) touch(n int) {
	if n > 0 {
		t.mu.Lock()
		t.last = time.Now()
		t.mu.Unlock()
	}
}

func (t *tracked) Read(b []byte) (int, error) {
	n, err := t.Conn.Read(b)
	t.touch(n)
	return n, err
}

func (t *tracked) Write(b []byte) (int, error) {
	n, err := t.Conn.Write(b)
	t.touch(n)
	return n, err
}

func (t *tracked) CloseWrite() error {
	if half, ok := t.Conn.(interface{ CloseWrite() error }); ok {
		return half.CloseWrite()
	}
	return t.Close()
}

func (t *tracked) Close() error {
	t.account.state.Lock()
	delete(t.account.public, t)
	t.account.state.Unlock()
	return t.Conn.Close()
}

// closeIdlePublic 断开安静了一会儿的公网连接。正在传东西的不动，免得把发到一半的消息断掉。
func (a *Account) closeIdlePublic() {
	a.state.Lock()
	var idle []*tracked
	for conn := range a.public {
		conn.mu.Lock()
		if time.Since(conn.last) > idleAfter {
			idle = append(idle, conn)
		}
		conn.mu.Unlock()
	}
	a.state.Unlock()
	for _, conn := range idle {
		conn.Close()
	}
}

type health struct {
	ProtocolVersion *int   `json:"protocol_version"`
	InstanceID      string `json:"instance_id"`
	PublicURL       string `json:"public_url"`
}

func isKomo(ctx context.Context, client *http.Client, base string) bool {
	return askHealth(ctx, client, base) != nil
}

// askHealth 答不出来、或者那头不是 Komo 就是空的。
func askHealth(ctx context.Context, client *http.Client, base string) *health {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, base+"/healthz", nil)
	if err != nil {
		return nil
	}
	resp, err := client.Do(req)
	if err != nil {
		return nil
	}
	defer resp.Body.Close()
	var h health
	err = json.NewDecoder(io.LimitReader(resp.Body, 64<<10)).Decode(&h)
	if resp.StatusCode != http.StatusOK || err != nil || h.ProtocolVersion == nil {
		return nil
	}
	return &h
}
