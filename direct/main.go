// komo-direct 是手机直连在 Komo 这一头的程序（docs/clients.md §5.2），里面跑 EasyTier。
//
// 它由 Gateway 拉起（crates/komo-gateway/src/easytier.rs），只管接入：打洞、https 证书，再把请求转给
// Gateway 的主监听。放不放行由 Gateway 判断。
//
// 与 Gateway 说话只用标准输入输出：第一行标准输入是 config，之后标准输入一关就退出（Gateway 没了，它也不留）；
// 标准输出一行一个 status。密钥因此不出现在命令行和环境变量里。
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"io"
	"log"
	"net/http"
	"os"
	"time"
)

type status struct {
	// certificate、ready、failed
	State string `json:"state"`
	// URL 是回答证书核对的地方。
	URL string `json:"url,omitempty"`
	// Relay 是手机接头的地方。
	Relay   string `json:"relay,omitempty"`
	Message string `json:"message,omitempty"`
}

func main() {
	log.SetFlags(0)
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

func httpServer(handler http.Handler) *http.Server {
	return &http.Server{
		Handler:           handler,
		ReadHeaderTimeout: 20 * time.Second,
		ErrorLog:          quiet(),
	}
}

func quiet() *log.Logger { return log.New(io.Discard, "", 0) }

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
