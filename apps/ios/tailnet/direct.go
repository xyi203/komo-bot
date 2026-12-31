package tailnet

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/rand/v2"
	"net"
	"net/http"
	"net/netip"
	"sync"
	"time"

	easytier "github.com/easytier/easytier/easytier-go"
	"github.com/easytier/easytier/easytier-go/platform"
	"github.com/easytier/easytier/easytier-go/platform/netstd"
)

const (
	// 直连连不上就马上改走公网，不让网页等。
	directDialTimeout = 3 * time.Second
	idleAfter         = 3 * time.Second
	// 见不到家里那台多久以后重新要一次配置：Gateway 重启会换密钥。
	lostAfter = 30 * time.Second
)

// relayAddress 是家里那个接头点在 EasyTier 里的写法。真正的连接走 Komo 的公网地址（见 [relaySockets]），
// 这个地址只是个记号，属于文档专用网段，不会真的有人用。
const relayAddress = "192.0.2.1"

// DirectConfig 是 Gateway 在 `/v1/direct` 给的。
type DirectConfig struct {
	Network string `json:"network"`
	Secret  string `json:"secret"`
	// Address 是家里那台在 EasyTier 里的地址。
	Address netip.Addr `json:"address"`
}

var errDirectOff = errors.New("这台 Komo 没开直连")

// keepDirect 一直试着连上直连，直到 ctx 结束。
func (a *Account) keepDirect(ctx context.Context, cookie string) {
	wait := 2 * time.Second
	for ctx.Err() == nil {
		a.setLinking(ctx, true)
		cfg, err := a.directConfig(ctx, cookie)
		if errors.Is(err, errDirectOff) {
			a.setLinking(ctx, false)
			return
		}
		if err == nil {
			started := time.Now()
			err = a.runDirect(ctx, cfg, cookie)
			if time.Since(started) > time.Minute {
				wait = 2 * time.Second
			}
		}
		a.setLinking(ctx, false)
		select {
		case <-ctx.Done():
		case <-time.After(wait):
		}
		wait = min(wait*2, time.Minute)
	}
}

// setLinking 不理上一轮留下的。
func (a *Account) setLinking(ctx context.Context, on bool) {
	a.state.Lock()
	defer a.state.Unlock()
	if ctx.Err() == nil {
		a.linking = on
	}
}

func (a *Account) directConfig(ctx context.Context, cookie string) (DirectConfig, error) {
	var cfg DirectConfig
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, a.base.JoinPath("/v1/direct").String(), nil)
	if err != nil {
		return cfg, err
	}
	req.Header.Set("Cookie", cookie)
	client := a.client(a.dial)
	defer client.CloseIdleConnections()
	resp, err := client.Do(req)
	if err != nil {
		return cfg, err
	}
	defer resp.Body.Close()
	switch {
	case resp.StatusCode == http.StatusOK:
		return cfg, json.NewDecoder(io.LimitReader(resp.Body, 64<<10)).Decode(&cfg)
	case resp.StatusCode < http.StatusInternalServerError:
		// 没登录、没开、旧版本：等 App 下一次叫。
		return cfg, errDirectOff
	default:
		return cfg, fmt.Errorf("取直连配置：%s", resp.Status)
	}
}

// oneCore 让上一个 EasyTier 收拾完再起下一个。
var oneCore sync.Mutex

func (a *Account) newHost(ctx context.Context, cookie string) (*easytier.Host, error) {
	services := netstd.Services()
	services.Sockets = relaySockets{SocketFactory: services.Sockets, account: a, cookie: cookie}
	services.Snapshot.InterfaceIPv4s, services.Snapshot.InterfaceIPv6s = localAddresses()
	return easytier.New(ctx, easytier.Options{Platform: services})
}

func newInstance(ctx context.Context, host *easytier.Host, cfg DirectConfig) (*easytier.Instance, error) {
	// 家里那台在 .1，手机随便挑一个：同时在线的就几台，撞上的机会很小，撞上了下次重连也会换。
	home := cfg.Address.As4()
	self := netip.AddrFrom4([4]byte{home[0], home[1], byte(1 + rand.IntN(250)), byte(1 + rand.IntN(250))})
	config, err := easytier.NewInstanceConfigBuilder(cfg.Network).NetworkSecret(cfg.Secret).
		Hostname("komo-phone").IPv4(netip.PrefixFrom(self, 16)).
		AddPeers("tcp://" + relayAddress + ":11010").Build()
	if err != nil {
		return nil, err
	}
	instance, err := host.CreateInstance(ctx, config)
	if err != nil {
		return nil, err
	}
	return instance, instance.Start(ctx)
}

// runDirect 跑一个节点，盯着它直连上没有。出错、或者太久见不到家里那台就返回。
func (a *Account) runDirect(ctx context.Context, cfg DirectConfig, cookie string) error {
	oneCore.Lock()
	defer oneCore.Unlock()
	if ctx.Err() != nil {
		return ctx.Err()
	}
	host, err := a.newHost(ctx, cookie)
	if err != nil {
		return err
	}
	defer func() {
		limit, cancel := context.WithTimeout(context.Background(), 3*time.Second)
		defer cancel()
		host.Close(limit)
	}()
	instance, err := newInstance(ctx, host, cfg)
	if err != nil {
		return err
	}
	var route *path
	defer func() {
		if route != nil {
			a.drop(route)
		}
	}()
	seen := time.Now()
	for {
		linked, direct := linkState(ctx, instance, cfg.Address)
		switch {
		case direct && route == nil:
			next := &path{instance: instance, address: net.JoinHostPort(cfg.Address.String(), "443"), conns: map[net.Conn]struct{}{}}
			if a.reaches(ctx, next) {
				route = next
				a.use(ctx, route)
			}
		case !direct && route != nil:
			a.drop(route)
			route = nil
		}
		if linked {
			seen = time.Now()
		} else if time.Since(seen) > lostAfter {
			return errors.New("见不到家里那台")
		}
		wait := 500 * time.Millisecond
		if route != nil {
			a.closeIdlePublic()
			wait = 2 * time.Second
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(wait):
		}
	}
}

// linkState：linked 是 EasyTier 里看得见家里那台，direct 是和它之间有直接的连接，不经接头点转。
func linkState(ctx context.Context, instance *easytier.Instance, home netip.Addr) (linked, direct bool) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	routes, err := instance.ListRoute(ctx)
	if err != nil {
		return false, false
	}
	peers, err := instance.ListPeer(ctx)
	if err != nil {
		return false, false
	}
	want := home.As4()
	number := uint32(want[0])<<24 | uint32(want[1])<<16 | uint32(want[2])<<8 | uint32(want[3])
	for _, route := range routes {
		if route.GetIpv4Addr().GetAddress().GetAddr() != number {
			continue
		}
		linked = true
		for _, peer := range peers {
			if peer.GetPeerId() == route.GetPeerId() && len(peer.GetConns()) > 0 {
				direct = true
			}
		}
	}
	return linked, direct
}

// reaches 用正式的证书经直连问一次 Komo：证书还没办好、那头不是 Komo 都不能用。
func (a *Account) reaches(ctx context.Context, route *path) bool {
	client := a.client(func(ctx context.Context, _, _ string) (net.Conn, error) { return route.dial(ctx) })
	defer client.CloseIdleConnections()
	return isKomo(ctx, client, a.base.Scheme+"://"+a.base.Host)
}

// path 是通了的直连，记着上面的连接，断了好一起关掉。
type path struct {
	instance *easytier.Instance
	address  string

	mu     sync.Mutex
	closed bool
	conns  map[net.Conn]struct{}
}

func (p *path) dial(ctx context.Context) (net.Conn, error) {
	conn, err := p.instance.Dial(ctx, "tcp4", p.address)
	if err != nil {
		return nil, err
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed {
		conn.Close()
		return nil, net.ErrClosed
	}
	p.conns[conn] = struct{}{}
	return &direct{Conn: conn, path: p}, nil
}

func (p *path) closeAll() {
	p.mu.Lock()
	p.closed = true
	conns := p.conns
	p.conns = nil
	p.mu.Unlock()
	for conn := range conns {
		conn.Close()
	}
}

type direct struct {
	net.Conn
	path *path
}

func (d *direct) CloseWrite() error {
	if half, ok := d.Conn.(interface{ CloseWrite() error }); ok {
		return half.CloseWrite()
	}
	return d.Close()
}

func (d *direct) Close() error {
	d.path.mu.Lock()
	delete(d.path.conns, d.Conn)
	d.path.mu.Unlock()
	return d.Conn.Close()
}

// relaySockets 把“连接头点”换成走 Komo 的公网地址（relay.go）：手机和家里都不用公共节点，也不用开端口。
type relaySockets struct {
	platform.SocketFactory
	account *Account
	cookie  string
}

func (s relaySockets) ConnectTCP(ctx context.Context, options platform.TCPConnectOptions) (net.Conn, error) {
	if options.RemoteAddr.IP.String() != relayAddress {
		return s.SocketFactory.ConnectTCP(ctx, options)
	}
	conn, err := s.account.openRelay(ctx, s.cookie)
	if err != nil {
		return nil, err
	}
	return addressed{Conn: conn, remote: options.RemoteAddr}, nil
}

// BindUDP 绕开 netstd 的一个毛病：绑不上时它返回的连接不是真的 nil，EasyTier 会拿去用，整个程序就崩了。
func (s relaySockets) BindUDP(ctx context.Context, options platform.UDPBindOptions) (net.PacketConn, error) {
	conn, err := s.SocketFactory.BindUDP(ctx, options)
	if err != nil {
		return nil, err
	}
	return conn, nil
}

// addressed 补上 EasyTier 要的地址：接头的连接自己报的不是 IP。
type addressed struct {
	net.Conn
	remote *net.TCPAddr
}

func (a addressed) RemoteAddr() net.Addr { return a.remote }
func (a addressed) LocalAddr() net.Addr  { return &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1)} }
