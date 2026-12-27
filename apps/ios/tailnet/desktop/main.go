// komo-tailnet 是桌面端内置的 Tailscale：桌面端自己作为一台设备加入操作者的网络，电脑上不用装 Tailscale 应用。
//
// 它由桌面端拉起（apps/desktop/src/main/tailnet.ts）。第一行标准输入是 config，之后标准输入一关就退出，桌面端没了它也不留；
// 标准输出只有一行 {"addr": "127.0.0.1:端口"}。之后都走这个地址上的 HTTP，每个请求要带 config 里的口令：
// /_tailnet/* 管登录和找电脑，其余原样转给选中的那台 Komo。
package main

import (
	"bufio"
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"time"

	"komo/tailnet"
)

type config struct {
	tailnet.Config
	Secret string `json:"secret"`
}

func main() {
	log.SetFlags(0)
	input := bufio.NewReader(os.Stdin)
	line, err := input.ReadBytes('\n')
	if err != nil {
		log.Fatal("这个程序由 Komo 桌面端启动，不能单独运行")
	}
	var cfg config
	if err := json.Unmarshal(line, &cfg); err != nil {
		log.Fatalf("看不懂配置：%v", err)
	}
	if cfg.Secret == "" {
		log.Fatal("配置里没有口令")
	}
	node, err := tailnet.Start(cfg.Config)
	if err != nil {
		log.Fatal(err)
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		log.Fatal(err)
	}
	go func() {
		err := http.Serve(listener, handler(node, cfg.Secret))
		log.Fatal(err)
	}()
	json.NewEncoder(os.Stdout).Encode(map[string]string{"addr": listener.Addr().String()})

	closed := make(chan struct{})
	go func() {
		io.Copy(io.Discard, input)
		close(closed)
	}()
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, os.Interrupt, syscall.SIGTERM)
	select {
	case <-closed:
	case <-stop:
	}
	node.Close()
}

func handler(node *tailnet.Node, secret string) http.Handler {
	mux := http.NewServeMux()
	control := func(pattern string, limit time.Duration, f func(context.Context, *http.Request) (any, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			ctx, cancel := context.WithTimeout(r.Context(), limit)
			defer cancel()
			value, err := f(ctx, r)
			w.Header().Set("Content-Type", "application/json; charset=utf-8")
			if err != nil {
				w.WriteHeader(http.StatusInternalServerError)
				value = map[string]any{"error": map[string]string{"message": err.Error()}}
			}
			json.NewEncoder(w).Encode(value)
		})
	}
	control("GET /_tailnet/status", 5*time.Second, func(ctx context.Context, _ *http.Request) (any, error) { return node.Status(ctx) })
	control("POST /_tailnet/login", 20*time.Second, func(ctx context.Context, _ *http.Request) (any, error) { return true, node.Login(ctx) })
	// 退出后这个 node 不能再用，桌面端收到回复就会关掉本程序、再起一个新的。
	control("POST /_tailnet/logout", 10*time.Second, func(ctx context.Context, _ *http.Request) (any, error) { return true, node.Logout(ctx) })
	control("GET /_tailnet/find", 20*time.Second, func(ctx context.Context, _ *http.Request) (any, error) { return node.Find(ctx) })
	control("POST /_tailnet/target", 5*time.Second, func(_ context.Context, r *http.Request) (any, error) {
		var body struct {
			URL string `json:"url"`
		}
		if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
			return nil, err
		}
		return true, node.SetTarget(body.URL)
	})
	control("/_tailnet/", time.Second, func(context.Context, *http.Request) (any, error) { return nil, errors.New("没有这个操作") })
	mux.Handle("/", node.Forward())

	want := []byte("Bearer " + secret)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// 回环地址上别的程序也连得到，没有口令的一律当没有这个地方。
		if subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), want) != 1 {
			http.NotFound(w, r)
			return
		}
		mux.ServeHTTP(w, r)
	})
}
