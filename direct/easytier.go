package main

import (
	"context"
	"crypto/tls"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httputil"
	"net/netip"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	easytier "github.com/easytier/easytier/easytier-go"
	"github.com/easytier/easytier/easytier-go/platform"
	"github.com/easytier/easytier/easytier-go/platform/netstd"
	"golang.org/x/crypto/acme/autocert"
)

// config 是标准输入的第一行。
//
// 这里跑两个 EasyTier 节点：home 是 Komo 本身；relay 只给手机接头，听在回环上，手机经 Gateway 的
// `/v1/direct/relay` 连过来。分成两个是因为 EasyTier 只和“还没连着”的节点打洞，手机直接连 home 就不打了。
type config struct {
	// Dir 放证书，只有本人能读。
	Dir     string `json:"dir"`
	Network string `json:"network"`
	Secret  string `json:"secret"`
	// Address 是 home 在 EasyTier 里的地址。
	Address netip.Addr `json:"address"`
	// Host 是 Komo 公网地址的主机名，直连也用它的证书，网页看到的是同一个地址。
	Host string `json:"host"`
	// Target 是 Gateway 的主监听，如 http://127.0.0.1:7777。
	Target string `json:"target"`
}

func run(ctx context.Context, cfg config) error {
	target, err := url.Parse(cfg.Target)
	if err != nil {
		return err
	}
	certs := filepath.Join(cfg.Dir, "certs")
	if err := os.MkdirAll(certs, 0o700); err != nil {
		return err
	}
	manager := &autocert.Manager{Prompt: autocert.AcceptTOS, Cache: autocert.DirCache(certs), HostPolicy: autocert.HostWhitelist(cfg.Host)}

	// relay 的端口只给 Gateway 用，要 EasyTier 的密钥才进得去。
	port, err := freePort("tcp4", "127.0.0.1:0")
	if err != nil {
		return err
	}
	relayAt := fmt.Sprintf("127.0.0.1:%d", port)
	services := netstd.Services()
	services.Sockets = sockets{services.Sockets}
	services.Snapshot.InterfaceIPv4s, services.Snapshot.InterfaceIPv6s = localAddresses()
	host, err := easytier.New(ctx, easytier.Options{Platform: services})
	if err != nil {
		return err
	}
	defer host.Close(context.Background())
	node := func(name string, at netip.Addr) *easytier.InstanceConfigBuilder {
		return easytier.NewInstanceConfigBuilder(cfg.Network).NetworkSecret(cfg.Secret).Hostname(name).IPv4(netip.PrefixFrom(at, 16))
	}
	if _, err := startNode(ctx, host, node("komo-relay", cfg.Address.Next()).
		AddListeners("tcp://"+relayAt).P2P(easytier.P2PPolicy{Disable: true})); err != nil {
		return err
	}
	v4, err := freePort("udp4", "0.0.0.0:0")
	if err != nil {
		return err
	}
	listeners := []string{fmt.Sprintf("udp://0.0.0.0:%d", v4)}
	// 有的机器没有 IPv6。
	if v6, err := freePort("udp6", "[::]:0"); err == nil {
		listeners = append(listeners, fmt.Sprintf("udp://[::]:%d", v6))
	}
	home, err := startNode(ctx, host, node("komo", cfg.Address).AddPeers("tcp://"+relayAt).AddListeners(listeners...))
	if err != nil {
		return err
	}

	// Let's Encrypt 来核对域名时的那一问，由 Gateway 转到这里。
	local, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return err
	}
	served := make(chan error, 2)
	go func() { served <- httpServer(manager.HTTPHandler(http.NotFoundHandler())).Serve(local) }()

	secure, err := home.Listen("tcp4", ":443")
	if err != nil {
		return err
	}
	site := httpServer(&httputil.ReverseProxy{
		// 不走系统代理：目标是本机。
		Transport: &http.Transport{Proxy: nil, DisableCompression: true, MaxIdleConnsPerHost: 16, IdleConnTimeout: time.Minute},
		ErrorLog:  quiet(),
		Rewrite: func(r *httputil.ProxyRequest) {
			r.SetURL(target)
			r.Out.Host = r.In.Host
		},
		ErrorHandler: func(w http.ResponseWriter, _ *http.Request, err error) {
			if !errors.Is(err, context.Canceled) {
				w.WriteHeader(http.StatusBadGateway)
			}
		},
	})
	site.TLSConfig = &tls.Config{GetCertificate: manager.GetCertificate}
	go func() { served <- site.ServeTLS(secure, "", "") }()

	at := "http://" + local.Addr().String()
	report(status{State: "certificate", URL: at, Relay: relayAt})
	for {
		// 先把证书办好，也顺带续期；没有它手机不会走直连。
		now, wait := status{State: "ready", URL: at, Relay: relayAt}, 12*time.Hour
		if _, err := manager.GetCertificate(modernHello(cfg.Host)); err != nil {
			now, wait = status{State: "certificate", URL: at, Relay: relayAt, Message: err.Error()}, 15*time.Minute
		}
		report(now)
		select {
		case <-ctx.Done():
			return nil
		case err := <-served:
			return err
		case <-time.After(wait):
		}
	}
}

type sockets struct{ platform.SocketFactory }

// BindUDP 绕开 netstd 的一个毛病：绑不上时它返回的连接不是真的 nil，EasyTier 会拿去用，整个程序就崩了。
func (s sockets) BindUDP(ctx context.Context, options platform.UDPBindOptions) (net.PacketConn, error) {
	conn, err := s.SocketFactory.BindUDP(ctx, options)
	if err != nil {
		return nil, err
	}
	return conn, nil
}

func startNode(ctx context.Context, host *easytier.Host, builder *easytier.InstanceConfigBuilder) (*easytier.Instance, error) {
	config, err := builder.Build()
	if err != nil {
		return nil, err
	}
	instance, err := host.CreateInstance(ctx, config)
	if err != nil {
		return nil, err
	}
	return instance, instance.Start(ctx)
}

// modernHello 像今天的浏览器那样要证书，办下来的就是手机会用到的那种。
func modernHello(host string) *tls.ClientHelloInfo {
	return &tls.ClientHelloInfo{
		ServerName:        host,
		CipherSuites:      []uint16{tls.TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256, tls.TLS_AES_128_GCM_SHA256},
		SignatureSchemes:  []tls.SignatureScheme{tls.ECDSAWithP256AndSHA256},
		SupportedCurves:   []tls.CurveID{tls.CurveP256},
		SupportedVersions: []uint16{tls.VersionTLS13, tls.VersionTLS12},
	}
}

func freePort(network, at string) (int, error) {
	if strings.HasPrefix(network, "udp") {
		conn, err := net.ListenPacket(network, at)
		if err != nil {
			return 0, err
		}
		defer conn.Close()
		return conn.LocalAddr().(*net.UDPAddr).Port, nil
	}
	listener, err := net.Listen(network, at)
	if err != nil {
		return 0, err
	}
	defer listener.Close()
	return listener.Addr().(*net.TCPAddr).Port, nil
}

// localAddresses 是网卡上的地址：手机和这台机器在同一个网络时照它们直接连。
func localAddresses() (v4, v6 []netip.Addr) {
	addrs, err := net.InterfaceAddrs()
	if err != nil {
		return nil, nil
	}
	for _, addr := range addrs {
		prefix, err := netip.ParsePrefix(addr.String())
		if err != nil || prefix.Addr().IsLoopback() || prefix.Addr().IsLinkLocalUnicast() {
			continue
		}
		if ip := prefix.Addr().Unmap(); ip.Is4() {
			v4 = append(v4, ip)
		} else {
			v6 = append(v6, ip)
		}
	}
	return v4, v6
}
