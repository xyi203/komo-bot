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
	"strings"
	"testing"
	"time"
)

// testCA 给假的 Komo 签证书。
type testCA struct {
	cert *x509.Certificate
	key  *ecdsa.PrivateKey
}

func newCA(t testing.TB) *testCA {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	must(t, err)
	template := &x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "komo test"}, NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(24 * time.Hour), IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign}
	raw, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	must(t, err)
	ca, err := x509.ParseCertificate(raw)
	must(t, err)
	return &testCA{cert: ca, key: key}
}

func (c *testCA) pem() []byte {
	return pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: c.cert.Raw})
}

func (c *testCA) issue(t testing.TB, host string) tls.Certificate {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	must(t, err)
	der, err := x509.CreateCertificate(rand.Reader, &x509.Certificate{
		SerialNumber: big.NewInt(time.Now().UnixNano()), Subject: pkix.Name{CommonName: host}, DNSNames: []string{host},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(24 * time.Hour),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}, c.cert, &key.PublicKey, c.key)
	must(t, err)
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}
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

// get 经代理打开 target。
func (c *testCA) get(t testing.TB, info ProxyInfo, password, target string) (string, error) {
	t.Helper()
	roots := x509.NewCertPool()
	roots.AddCert(c.cert)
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

// phoneTo 是一台连着假 Komo 的手机，假 Komo 在 komo.example.com。
func phoneTo(t testing.TB, handler http.Handler) (*testCA, *Account) {
	t.Helper()
	ca := newCA(t)
	komo := httptest.NewUnstartedServer(handler)
	komo.TLS = &tls.Config{Certificates: []tls.Certificate{ca.issue(t, "komo.example.com")}}
	komo.StartTLS()
	t.Cleanup(komo.Close)
	file := filepath.Join(t.TempDir(), "ca.pem")
	must(t, os.WriteFile(file, ca.pem(), 0o600))
	phone, err := OpenAccount(AccountConfig{URL: komoURL, CAFile: file})
	must(t, err)
	t.Cleanup(phone.Close)
	phone.outside = func(ctx context.Context, network, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, network, komo.Listener.Addr().String())
	}
	return ca, phone
}

const komoURL = "https://komo.example.com/"

// 要口令、只连 Komo；系统收走监听的套接字之后，要能用原来的端口和口令接着连。
func TestProxy(t *testing.T) {
	ca, phone := phoneTo(t, komoHandler("hello"))
	info, err := phone.Proxy()
	must(t, err)
	get := func(password, target string) (string, error) { return ca.get(t, info, password, target) }
	if body, err := get(info.Password, komoURL); err != nil || body != "hello" {
		t.Fatalf("经代理打开得到 %q、%v", body, err)
	}
	if _, err := get("wrong", komoURL); err == nil || !strings.Contains(err.Error(), "Proxy Authentication Required") {
		t.Errorf("口令不对时得到 %v", err)
	}
	if _, err := get(info.Password, "https://nas.example.com/"); err == nil {
		t.Error("代理连到了 Komo 以外的地方")
	}
	if again, _ := phone.Proxy(); again != info {
		t.Fatalf("没断也换了代理：%v → %v", info, again)
	}
	phone.listener.Close()
	if after, err := phone.Proxy(); err != nil || after != info {
		t.Fatalf("重开后代理变了：%v → %v、%v", info, after, err)
	}
	if body, err := get(info.Password, komoURL); err != nil || body != "hello" {
		t.Fatalf("重开后得到 %q、%v", body, err)
	}
}

func TestPage(t *testing.T) {
	_, phone := phoneTo(t, komoHandler("<!doctype html>hello"))
	if body, err := phone.Page(context.Background()); err != nil || body != "<!doctype html>hello" {
		t.Fatalf("首页是 %q、%v", body, err)
	}
	_, phone = phoneTo(t, http.NotFoundHandler())
	if body, err := phone.Page(context.Background()); err == nil {
		t.Fatalf("404 也当成了首页：%q", body)
	}
}

func TestSetTargetRejectsPlainHTTP(t *testing.T) {
	p := &localProxy{}
	for _, bad := range []string{"http://komo.example.com/", "komo.example.com", ""} {
		if p.SetTarget(bad) == nil {
			t.Errorf("%q 不该收下", bad)
		}
	}
	must(t, p.SetTarget("https://Komo.example.com:8443/x"))
	if p.target != "komo.example.com:8443" {
		t.Errorf("target = %q", p.target)
	}
}

// 不是测试：给模拟器里的 App 当对面的 Komo，流水线用（scripts/simulator-check.sh）。
// KOMO_CHECK 是一个目录：写进 url 和 ca.pem；网页自查的结果写进 report.json，等 stop 出现再退出。
func TestHoldKomo(t *testing.T) {
	dir := os.Getenv("KOMO_CHECK")
	if dir == "" {
		t.Skip("只在 scripts/simulator-check.sh 里跑")
	}
	page, err := os.ReadFile("testdata/check.html")
	must(t, err)
	ca := newCA(t)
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
	komo := httptest.NewUnstartedServer(mux)
	// 安卓模拟器只认 localhost，iPhone 的代理不管 localhost，各用各的。
	komo.TLS = &tls.Config{Certificates: []tls.Certificate{ca.issue(t, "komo.localhost"), ca.issue(t, "localhost")}}
	komo.StartTLS()
	must(t, os.WriteFile(filepath.Join(dir, "ca.pem"), ca.pem(), 0o644))
	_, port, _ := net.SplitHostPort(komo.Listener.Addr().String())
	must(t, os.WriteFile(filepath.Join(dir, "url"), []byte("https://komo.localhost:"+port+"/"), 0o644))
	for {
		if _, err := os.Stat(filepath.Join(dir, "stop")); err == nil {
			return
		}
		time.Sleep(200 * time.Millisecond)
	}
}
