package tailnet

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"
)

const cookie = "komo_session=good"

// household 是家里那一头：假的 Gateway，后面是真的 komo-direct 跑着 EasyTier。
type household struct {
	ca     *testCA
	host   string
	public *httptest.Server
	stop   func()
	// 手机往接头发了几次、多少字节。
	posts, posted atomic.Int64
}

func newHousehold(t testing.TB) *household {
	t.Helper()
	h := &household{ca: newCA(t), host: "komo.example.com"}
	bin := filepath.Join(t.TempDir(), "komo-direct")
	build := exec.Command("go", "build", "-o", bin, ".")
	build.Dir = "../../../direct"
	if out, err := build.CombinedOutput(); err != nil {
		t.Fatalf("编不出 komo-direct：%v\n%s", err, out)
	}

	// 直连进来的请求由它转给这个监听；公网那边的由下面的 public 答，好分清走了哪条路。
	inside := httptest.NewServer(komoHandler("direct"))
	t.Cleanup(inside.Close)
	dir := t.TempDir()
	// 证书放进它的缓存，就不去找 Let's Encrypt。
	must(t, os.MkdirAll(filepath.Join(dir, "certs"), 0o700))
	cert := h.ca.issue(t, h.host)
	must(t, os.WriteFile(filepath.Join(dir, "certs", h.host), certPEM(t, cert), 0o600))
	cfg := DirectConfig{Network: "komo", Secret: fmt.Sprint(time.Now().UnixNano()), Address: netip.MustParseAddr("10.126.0.1")}
	line, err := json.Marshal(map[string]any{
		"dir": dir, "network": cfg.Network, "secret": cfg.Secret, "address": cfg.Address, "host": h.host, "target": inside.URL,
	})
	must(t, err)
	helper := exec.Command(bin)
	helper.Stderr = os.Stderr
	stdin, err := helper.StdinPipe()
	must(t, err)
	stdout, err := helper.StdoutPipe()
	must(t, err)
	must(t, helper.Start())
	h.stop = func() { stdin.Close(); helper.Wait() }
	t.Cleanup(h.stop)
	fmt.Fprintf(stdin, "%s\n", line)
	var relay string
	lines := bufio.NewScanner(stdout)
	for lines.Scan() {
		var st struct{ State, Relay string }
		must(t, json.Unmarshal(lines.Bytes(), &st))
		if st.State == "ready" {
			relay = st.Relay
			break
		}
	}
	if relay == "" {
		t.Fatal("komo-direct 没起来")
	}

	mux := http.NewServeMux()
	mux.Handle("/", komoHandler("public"))
	signedIn := func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("Cookie") != cookie {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			next.ServeHTTP(w, r)
		})
	}
	mux.Handle("GET /v1/direct", signedIn(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { json.NewEncoder(w).Encode(cfg) })))
	// 和 Gateway 的 `http/easytier.rs` 同样的约定。
	var up net.Conn
	mux.Handle("GET /v1/direct/relay", signedIn(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		node, err := net.Dial("tcp", relay)
		if err != nil {
			w.WriteHeader(http.StatusNotFound)
			return
		}
		defer node.Close()
		context.AfterFunc(r.Context(), func() { node.Close() })
		up = node
		fmt.Fprint(w, "event: open\ndata: one\n\n")
		w.(http.Flusher).Flush()
		for buf := make([]byte, 16<<10); ; {
			n, err := node.Read(buf)
			if err != nil {
				return
			}
			fmt.Fprintf(w, "data: %s\n\n", base64.StdEncoding.EncodeToString(buf[:n]))
			w.(http.Flusher).Flush()
		}
	})))
	mux.Handle("POST /v1/direct/relay/one", signedIn(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n, err := io.Copy(up, r.Body)
		if err != nil {
			w.WriteHeader(http.StatusNotFound)
			return
		}
		h.posts.Add(1)
		h.posted.Add(n)
		w.WriteHeader(http.StatusNoContent)
	})))
	h.public = httptest.NewUnstartedServer(mux)
	h.public.TLS = &tls.Config{Certificates: []tls.Certificate{cert}}
	h.public.StartTLS()
	t.Cleanup(h.public.Close)
	return h
}

func certPEM(t testing.TB, cert tls.Certificate) []byte {
	t.Helper()
	key, err := x509.MarshalECPrivateKey(cert.PrivateKey.(*ecdsa.PrivateKey))
	must(t, err)
	out := pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: key})
	for _, raw := range cert.Certificate {
		out = append(out, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: raw})...)
	}
	return out
}

func (h *household) phone(t testing.TB) *Account {
	t.Helper()
	ca := filepath.Join(t.TempDir(), "ca.pem")
	must(t, os.WriteFile(ca, h.ca.pem(), 0o600))
	a, err := OpenAccount(AccountConfig{URL: "https://" + h.host + "/", CAFile: ca})
	must(t, err)
	a.outside = func(ctx context.Context, network, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, network, h.public.Listener.Addr().String())
	}
	t.Cleanup(a.Close)
	return a
}

// 没登录走公网；登录后自动打通直连、改走直连；退出登录、家里那头没了都回到公网，网页的地址一直不变。
func TestAccountMovesToDirectAndBack(t *testing.T) {
	h := newHousehold(t)
	phone := h.phone(t)
	info, err := phone.Proxy()
	must(t, err)
	target := "https://" + h.host + "/"
	opens := func(want string) func() bool {
		return func() bool {
			body, err := h.ca.get(t, info, info.Password, target)
			return err == nil && body == want
		}
	}
	if !phone.IsKomo(context.Background()) {
		t.Fatal("认不出 Komo")
	}
	if !opens("public")() {
		t.Fatal("没登录时公网打不开")
	}
	phone.SignedIn("komo_session=bad")
	time.Sleep(time.Second)
	if phone.Direct() {
		t.Fatal("没登录也连上了直连")
	}

	phone.SignedIn(cookie)
	began := time.Now()
	waitFor(t, "直连", phone.Direct)
	t.Logf("直连用了 %v，接头上行 %d 次 %d 字节", time.Since(began), h.posts.Load(), h.posted.Load())
	if !opens("direct")() {
		t.Fatal("直连通了，网页还走公网")
	}
	if page, err := phone.Page(context.Background()); err != nil || page != "direct" {
		t.Fatalf("首页是 %q、%v", page, err)
	}
	if _, err := h.ca.get(t, info, info.Password, "https://nas.example.com/"); err == nil {
		t.Error("代理连到了 Komo 以外的地方")
	}

	phone.Pause()
	if phone.Direct() || !opens("public")() {
		t.Fatal("退到后台没收起直连")
	}
	phone.SignedIn(cookie)
	waitFor(t, "回到前台再直连", phone.Direct)

	phone.SignedIn("")
	if phone.Direct() || !opens("public")() {
		t.Fatal("退出登录后没回到公网")
	}

	phone.SignedIn(cookie)
	waitFor(t, "再次直连", phone.Direct)
	h.stop()
	waitFor(t, "家里那头没了，回到公网", opens("public"))
}

// 直连通了以后，闲着的公网连接要断开，正在传的不动。
func TestIdlePublicConnectionsAreClosed(t *testing.T) {
	a, err := OpenAccount(AccountConfig{URL: "https://komo.example.com/"})
	must(t, err)
	here, there := net.Pipe()
	defer there.Close()
	idle := a.track(here).(*tracked)
	other, far := net.Pipe()
	defer far.Close()
	busy := a.track(other).(*tracked)
	idle.last = time.Now().Add(-time.Minute)
	a.closeIdlePublic()
	if _, err := here.Write([]byte("x")); err == nil {
		t.Error("闲着的没断")
	}
	if len(a.public) != 1 {
		t.Errorf("还记着 %d 条，应该是 1", len(a.public))
	}
	if _, ok := a.public[busy]; !ok {
		t.Error("正在用的断了")
	}
}

// Komo 报出新地址就换过去；报的是自己、打不开、是别人的 Komo 都不换。
func TestNewAddress(t *testing.T) {
	ca := newCA(t)
	serve := func(host, instance, public string) string {
		srv := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			json.NewEncoder(w).Encode(map[string]any{"protocol_version": 1, "instance_id": instance, "public_url": public})
		}))
		srv.TLS = &tls.Config{Certificates: []tls.Certificate{ca.issue(t, host)}}
		srv.StartTLS()
		t.Cleanup(srv.Close)
		return srv.Listener.Addr().String()
	}
	file := filepath.Join(t.TempDir(), "ca.pem")
	must(t, os.WriteFile(file, ca.pem(), 0o600))
	for _, c := range []struct{ name, public, instance, want string }{
		{"换了", "https://new.example.com", "mine", "https://new.example.com/"},
		{"没换", "https://old.example.com", "mine", ""},
		{"没配公开地址", "", "mine", ""},
		{"没加密", "http://new.example.com", "mine", ""},
		{"打不开", "https://gone.example.com", "mine", ""},
		{"别人的 Komo", "https://new.example.com", "other", ""},
	} {
		hosts := map[string]string{
			"old.example.com:443": serve("old.example.com", "mine", c.public),
			"new.example.com:443": serve("new.example.com", c.instance, c.public),
		}
		a, err := OpenAccount(AccountConfig{URL: "https://old.example.com/", CAFile: file})
		must(t, err)
		a.outside = func(ctx context.Context, network, addr string) (net.Conn, error) {
			if hosts[addr] == "" {
				return nil, fmt.Errorf("没有 %s", addr)
			}
			return (&net.Dialer{}).DialContext(ctx, network, hosts[addr])
		}
		if got := a.NewAddress(context.Background()); got != c.want {
			t.Errorf("%s：得到 %q，应该是 %q", c.name, got, c.want)
		}
		a.Close()
	}
}
