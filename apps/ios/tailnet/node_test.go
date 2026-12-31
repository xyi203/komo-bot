package tailnet

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"golang.org/x/net/proxy"
	"tailscale.com/net/netns"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/logger"
)

const domain = "komo-test.ts.net"

// simnet 是在本机跑的一个小 tailnet：控制服务器、中继，和几台设备。
type simnet struct {
	control *testcontrol.Server
	url     string
	ca      *x509.Certificate
	caKey   *ecdsa.PrivateKey
}

func newSimnet(t testing.TB) *simnet {
	t.Helper()
	netns.SetEnabled(false)
	t.Cleanup(func() { netns.SetEnabled(true) })
	control := &testcontrol.Server{
		DERPMap:          integration.RunDERPAndSTUN(t, logger.Discard, "127.0.0.1"),
		DNSConfig:        &tailcfg.DNSConfig{Proxied: true},
		MagicDNSDomain:   domain,
		AllNodesSameUser: true,
		AllOnline:        true,
		Logf:             logger.Discard,
	}
	control.HTTPTestServer = httptest.NewUnstartedServer(control)
	control.HTTPTestServer.Start()
	t.Cleanup(control.HTTPTestServer.Close)

	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	must(t, err)
	ca := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "Komo test root"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(24 * time.Hour),
		IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign,
	}
	der, err := x509.CreateCertificate(rand.Reader, ca, ca, &key.PublicKey, key)
	must(t, err)
	ca, err = x509.ParseCertificate(der)
	must(t, err)
	return &simnet{control: control, url: control.HTTPTestServer.URL, ca: ca, caKey: key}
}

func (s *simnet) caPEM() []byte {
	return pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: s.ca.Raw})
}

func (s *simnet) cert(t testing.TB, host string) tls.Certificate {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	must(t, err)
	der, err := x509.CreateCertificate(rand.Reader, &x509.Certificate{
		SerialNumber: big.NewInt(time.Now().UnixNano()), Subject: pkix.Name{CommonName: host}, DNSNames: []string{host},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(24 * time.Hour),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}, s.ca, &key.PublicKey, s.caKey)
	must(t, err)
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}
}

// computer 加一台设备，在 443 上用 https 提供 handler。
func (s *simnet) computer(t testing.TB, name string, handler http.Handler) *tsnet.Server {
	t.Helper()
	srv := &tsnet.Server{Dir: t.TempDir(), Hostname: name, ControlURL: s.url, UserLogf: logger.Discard}
	t.Cleanup(func() { srv.Close() })
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	_, err := srv.Up(ctx)
	must(t, err)
	ln, err := srv.Listen("tcp", ":443")
	must(t, err)
	go http.Serve(tls.NewListener(ln, &tls.Config{Certificates: []tls.Certificate{s.cert(t, name+"."+domain)}}), handler)
	return srv
}

func komoHandler(body string) http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("/healthz", func(w http.ResponseWriter, _ *http.Request) {
		fmt.Fprint(w, `{"status":"ok","protocol_version":1,"version":"0.0.0"}`)
	})
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		fmt.Fprint(w, body)
	})
	return mux
}

func must(t testing.TB, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func waitFor(t testing.TB, what string, ok func() bool) {
	t.Helper()
	for deadline := time.Now().Add(40 * time.Second); time.Now().Before(deadline); time.Sleep(100 * time.Millisecond) {
		if ok() {
			return
		}
	}
	t.Fatalf("等不到：%s", what)
}

func (s *simnet) phone(t testing.TB) *Node {
	t.Helper()
	return s.phoneWith(t, Config{})
}

func (s *simnet) phoneWith(t testing.TB, cfg Config) *Node {
	t.Helper()
	cfg.Dir, cfg.Hostname, cfg.ControlURL = t.TempDir(), "komo-phone", s.url
	// Go 在 Linux 与 macOS 上都认不到测试根证书，find 的 https 客户端要显式带上。
	cfg.CAFile = filepath.Join(t.TempDir(), "ca.pem")
	must(t, os.WriteFile(cfg.CAFile, s.caPEM(), 0o600))
	node, err := Start(cfg)
	must(t, err)
	t.Cleanup(func() { node.Close() })
	return node
}

func status(t testing.TB, n *Node) Status {
	t.Helper()
	st, err := n.Status(context.Background())
	must(t, err)
	return st
}

func (s *simnet) get(t testing.TB, info ProxyInfo, password, url string) (string, error) {
	t.Helper()
	dialer, err := proxy.SOCKS5("tcp", net.JoinHostPort(info.Host, strconv.Itoa(info.Port)), &proxy.Auth{User: info.Username, Password: password}, nil)
	must(t, err)
	roots := x509.NewCertPool()
	roots.AddCert(s.ca)
	client := &http.Client{Timeout: 10 * time.Second, Transport: &http.Transport{Dial: dialer.Dial, TLSClientConfig: &tls.Config{RootCAs: roots}}}
	defer client.CloseIdleConnections()
	resp, err := client.Get(url)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(resp.Body)
	return string(body), err
}

func (s *simnet) getHTTP(t testing.TB, info ProxyInfo, password, target string) (string, error) {
	t.Helper()
	roots := x509.NewCertPool()
	roots.AddCert(s.ca)
	via := &url.URL{Scheme: "http", Host: fmt.Sprintf("%s:%d", info.Host, info.Port), User: url.UserPassword(info.Username, password)}
	client := &http.Client{Timeout: 10 * time.Second, Transport: &http.Transport{Proxy: http.ProxyURL(via), TLSClientConfig: &tls.Config{RootCAs: roots}}}
	defer client.CloseIdleConnections()
	resp, err := client.Get(target)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(resp.Body)
	return string(body), err
}

func TestSignInFindAndBrowse(t *testing.T) {
	net := newSimnet(t)
	net.computer(t, "mac-komo", komoHandler("hello from komo"))
	net.computer(t, "nas", http.NotFoundHandler())
	net.control.RequireAuth = true

	phone := net.phone(t)
	waitFor(t, "登录地址", func() bool { return status(t, phone).AuthURL != "" })
	if st := status(t, phone); st.State != "signed_out" {
		t.Fatalf("登录前的状态是 %q", st.State)
	}
	if !net.control.CompleteAuth(status(t, phone).AuthURL) {
		t.Fatal("登录地址不对")
	}
	waitFor(t, "登录完成", func() bool { return status(t, phone).State == "ready" })
	if status(t, phone).Login == "" {
		t.Error("登录后没有账号名")
	}

	var found []Computer
	waitFor(t, "找到电脑", func() bool {
		var err error
		found, err = phone.Find(context.Background())
		must(t, err)
		return len(found) > 0
	})
	want := Computer{Name: "mac-komo", URL: "https://mac-komo." + domain + "/"}
	if len(found) != 1 || found[0] != want {
		t.Fatalf("找到 %v，应该只有 %v", found, want)
	}

	must(t, phone.SetTarget(want.URL))
	info, err := phone.Proxy()
	must(t, err)
	if body, err := net.get(t, info, info.Password, want.URL); err != nil || body != "hello from komo" {
		t.Fatalf("经代理打开得到 %q、%v", body, err)
	}
	if _, err := net.get(t, info, "wrong", want.URL); err == nil {
		t.Error("口令不对也连上了")
	}
	if _, err := net.get(t, info, info.Password, "https://nas."+domain+"/"); err == nil {
		t.Error("代理连到了 Komo 以外的设备")
	}
}

// iOS 收走监听的套接字之后，回到前台要能用原来的端口和口令接着连。
func TestProxyReopensOnSamePort(t *testing.T) {
	net := newSimnet(t)
	net.computer(t, "mac-komo", komoHandler("hello"))
	phone := net.phone(t)
	waitFor(t, "联网", func() bool { return status(t, phone).State == "ready" })
	url := "https://mac-komo." + domain + "/"
	must(t, phone.SetTarget(url))
	before, err := phone.Proxy()
	must(t, err)
	if again, _ := phone.Proxy(); again != before {
		t.Fatalf("没断也换了代理：%v → %v", before, again)
	}

	phone.listener.Close()
	must(t, phone.Resume(context.Background()))
	after, err := phone.Proxy()
	must(t, err)
	if after != before {
		t.Fatalf("重开后代理变了：%v → %v", before, after)
	}
	waitFor(t, "重开后打开网页", func() bool {
		body, err := net.get(t, after, after.Password, url)
		return err == nil && body == "hello"
	})
}

// 安卓的网页视图用 HTTP CONNECT：口令、只连 Komo、断了在原端口重开，都和 SOCKS5 一样。
func TestHTTPProxy(t *testing.T) {
	net := newSimnet(t)
	net.computer(t, "mac-komo", komoHandler("hello"))
	net.computer(t, "nas", komoHandler("nas"))
	phone := net.phoneWith(t, Config{HTTPProxy: true})
	waitFor(t, "联网", func() bool { return status(t, phone).State == "ready" })
	target := "https://mac-komo." + domain + "/"
	must(t, phone.SetTarget(target))
	info, err := phone.Proxy()
	must(t, err)
	get := func(password, target string) (string, error) { return net.getHTTP(t, info, password, target) }
	waitFor(t, "经代理打开网页", func() bool { body, err := get(info.Password, target); return err == nil && body == "hello" })
	if _, err := get("wrong", target); err == nil || !strings.Contains(err.Error(), "Proxy Authentication Required") {
		t.Errorf("口令不对时得到 %v", err)
	}
	if _, err := get(info.Password, "https://nas."+domain+"/"); err == nil {
		t.Error("代理连到了 Komo 以外的设备")
	}
	if again, _ := phone.Proxy(); again != info {
		t.Fatalf("没断也换了代理：%v → %v", info, again)
	}
	phone.listener.Close()
	if after, err := phone.Proxy(); err != nil || after != info {
		t.Fatalf("重开后代理变了：%v → %v、%v", info, after, err)
	}
	if body, err := get(info.Password, target); err != nil || body != "hello" {
		t.Fatalf("重开后得到 %q、%v", body, err)
	}
}

// App 重开时先开网页：还没连上网时经代理来的请求要等到连上，不能马上失败。
func TestProxyWaitsForStartup(t *testing.T) {
	for _, http := range []bool{false, true} {
		t.Run(fmt.Sprintf("http=%v", http), func(t *testing.T) {
			net := newSimnet(t)
			net.computer(t, "mac-komo", komoHandler("hello"))
			first := net.phoneWith(t, Config{HTTPProxy: http})
			waitFor(t, "联网", func() bool { return status(t, first).State == "ready" })
			dir := first.srv.Dir
			first.Close()

			again, err := Start(Config{Dir: dir, Hostname: "komo-phone", ControlURL: net.url, HTTPProxy: http})
			must(t, err)
			t.Cleanup(func() { again.Close() })
			target := "https://mac-komo." + domain + "/"
			must(t, again.SetTarget(target))
			info, err := again.Proxy()
			must(t, err)
			if st := status(t, again); st.State == "ready" {
				t.Fatal("一启动就连上了，这个测试测不到等待")
			}
			get := net.get
			if http {
				get = net.getHTTP
			}
			if body, err := get(t, info, info.Password, target); err != nil || body != "hello" {
				t.Fatalf("没等到连上：%q、%v", body, err)
			}
		})
	}
}

func TestPage(t *testing.T) {
	net := newSimnet(t)
	net.computer(t, "mac-komo", komoHandler("<!doctype html>hello"))
	net.computer(t, "nas", http.NotFoundHandler())
	phone := net.phone(t)
	waitFor(t, "联网", func() bool { return status(t, phone).State == "ready" })
	if body, err := phone.Page(context.Background(), "https://mac-komo."+domain+"/"); err != nil || body != "<!doctype html>hello" {
		t.Fatalf("首页是 %q、%v", body, err)
	}
	if body, err := phone.Page(context.Background(), "https://nas."+domain+"/"); err == nil {
		t.Fatalf("404 也当成了首页：%q", body)
	}
}

// 退出后存下的登录状态要删掉，用同一个目录能重新登录。
func TestLogoutThenLoginAgain(t *testing.T) {
	net := newSimnet(t)
	phone := net.phone(t)
	waitFor(t, "联网", func() bool { return status(t, phone).State == "ready" })
	dir := phone.srv.Dir
	must(t, phone.Logout(context.Background()))
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Fatalf("登录状态还在：%v", err)
	}
	net.control.RequireAuth = true
	again, err := Start(Config{Dir: dir, Hostname: "komo-iphone", ControlURL: net.url})
	must(t, err)
	t.Cleanup(func() { again.Close() })
	waitFor(t, "新的登录地址", func() bool { return status(t, again).AuthURL != "" })
	if !net.control.CompleteAuth(status(t, again).AuthURL) {
		t.Fatal("登录地址不对")
	}
	waitFor(t, "重新登录", func() bool { return status(t, again).State == "ready" })
}

func TestSetTargetRejectsPlainHTTP(t *testing.T) {
	n := &Node{}
	for _, bad := range []string{"http://mac.ts.net/", "mac.ts.net", ""} {
		if n.SetTarget(bad) == nil {
			t.Errorf("%q 不该收下", bad)
		}
	}
	must(t, n.SetTarget("https://Mac.ts.net:8443/x"))
	if n.target != "mac.ts.net:8443" {
		t.Errorf("target = %q", n.target)
	}
}

// 不是测试：给模拟器里的 App 当对面的网络，流水线用（scripts/simulator-check.sh）。
// KOMO_SIMNET 是一个目录：写进 control-url 和 ca.pem；App 开始登录后过 KOMO_SIMNET_LOGIN_DELAY 自动登录；
// 网页自查的结果写进 report.json，之后等 stop 出现再退出。
func TestHoldSimnet(t *testing.T) {
	dir := os.Getenv("KOMO_SIMNET")
	if dir == "" {
		t.Skip("只在 scripts/simulator-check.sh 里跑")
	}
	delay, _ := time.ParseDuration(os.Getenv("KOMO_SIMNET_LOGIN_DELAY"))
	page, err := os.ReadFile("testdata/check.html")
	must(t, err)
	net := newSimnet(t)
	mux := http.NewServeMux()
	web := komoHandler(string(page))
	mux.Handle("/", web)
	// App 自己来取的那份做个记号，重开后网页说得出自己是不是存下的。
	saved := komoHandler(strings.Replace(string(page), `name="from" content="web"`, `name="from" content="saved"`, 1))
	mux.HandleFunc("GET /{$}", func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(r.UserAgent(), "Go-http-client") {
			saved.ServeHTTP(w, r)
			return
		}
		web.ServeHTTP(w, r)
	})
	mux.HandleFunc("GET /events", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		for i := 0; ; i++ {
			fmt.Fprintf(w, "data: %d\n\n", i)
			w.(http.Flusher).Flush()
			select {
			case <-r.Context().Done():
				return
			case <-time.After(500 * time.Millisecond):
			}
		}
	})
	mux.HandleFunc("POST /report", func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		// 带上服务器看到的 Host 与 Origin：Gateway 靠它们核对来源。
		report := fmt.Sprintf(`{"host":%q,"origin":%q,"page":%s}`, r.Host, r.Header.Get("Origin"), body)
		os.WriteFile(filepath.Join(dir, "report.json"), []byte(report), 0o644)
	})
	net.computer(t, "mac-komo", mux)
	net.control.RequireAuth = true
	must(t, os.WriteFile(filepath.Join(dir, "ca.pem"), net.caPEM(), 0o644))
	must(t, os.WriteFile(filepath.Join(dir, "control-url"), []byte(net.url), 0o644))

	for {
		if raw, err := os.ReadFile(filepath.Join(dir, "auth-url")); err == nil && strings.Contains(string(raw), "/auth/") {
			time.Sleep(delay)
			net.control.CompleteAuth(strings.TrimSpace(string(raw)))
			os.Remove(filepath.Join(dir, "auth-url"))
		}
		if _, err := os.Stat(filepath.Join(dir, "stop")); err == nil {
			return
		}
		time.Sleep(200 * time.Millisecond)
	}
}
