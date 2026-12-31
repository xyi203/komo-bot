// capi 把 tailnet 包成C 函数。iPhone App 编成静态库（apps/ios/scripts/build-tailnet.sh），
// 安卓 App 编成动态库，再由 jni_android.c 转给 Kotlin（apps/android/scripts/build-tailnet.sh）。
//
// 每个函数都返回一段 JSON：成功是 {"ok": …}，失败是 {"error": "…"}；用完要交给 KomoTailnetFree。
// 除 KomoTailnetFree 外都可能等网络，App 那边不要在主线程调。
package main

// #include <stdlib.h>
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"sync"
	"time"
	"unsafe"

	"komo/tailnet"
)

var (
	mu   sync.Mutex
	node *tailnet.Node
)

func main() {}

func reply(value any, err error) *C.char {
	body := map[string]any{"ok": value}
	if err != nil {
		body = map[string]any{"error": err.Error()}
	}
	raw, err := json.Marshal(body)
	if err != nil {
		raw = []byte(`{"error":"encode"}`)
	}
	return C.CString(string(raw))
}

func call(limit time.Duration, f func(context.Context, *tailnet.Node) (any, error)) *C.char {
	mu.Lock()
	n := node
	mu.Unlock()
	if n == nil {
		return reply(nil, errors.New("not started"))
	}
	ctx, cancel := context.WithTimeout(context.Background(), limit)
	defer cancel()
	return reply(f(ctx, n))
}

// KomoTailnetStart 收 Config 的 JSON。已经启动过就什么都不做。
//
//export KomoTailnetStart
func KomoTailnetStart(config *C.char) *C.char {
	var cfg tailnet.Config
	if err := json.Unmarshal([]byte(C.GoString(config)), &cfg); err != nil {
		return reply(nil, err)
	}
	mu.Lock()
	defer mu.Unlock()
	if node != nil {
		return reply(true, nil)
	}
	n, err := tailnet.Start(cfg)
	if err != nil {
		return reply(nil, err)
	}
	node = n
	return reply(true, nil)
}

//export KomoTailnetStatus
func KomoTailnetStatus() *C.char {
	return call(5*time.Second, func(ctx context.Context, n *tailnet.Node) (any, error) { return n.Status(ctx) })
}

//export KomoTailnetLogin
func KomoTailnetLogin() *C.char {
	return call(20*time.Second, func(ctx context.Context, n *tailnet.Node) (any, error) { return true, n.Login(ctx) })
}

// KomoTailnetLogout 退出后回到没启动的状态，要再用就重新 KomoTailnetStart。
//
//export KomoTailnetLogout
func KomoTailnetLogout() *C.char {
	mu.Lock()
	defer mu.Unlock()
	if node == nil {
		return reply(true, nil)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	err := node.Logout(ctx)
	node = nil
	return reply(true, err)
}

//export KomoTailnetFind
func KomoTailnetFind() *C.char {
	return call(20*time.Second, func(ctx context.Context, n *tailnet.Node) (any, error) { return n.Find(ctx) })
}

// KomoTailnetProxy 把代理对准 target（Komo 的 https 地址）并返回 ProxyInfo。
//
//export KomoTailnetProxy
func KomoTailnetProxy(target *C.char) *C.char {
	url := C.GoString(target)
	return call(5*time.Second, func(_ context.Context, n *tailnet.Node) (any, error) {
		if err := n.SetTarget(url); err != nil {
			return nil, err
		}
		return n.Proxy()
	})
}

// KomoTailnetPage 取 target 的首页 HTML。
//
//export KomoTailnetPage
func KomoTailnetPage(target *C.char) *C.char {
	url := C.GoString(target)
	return call(10*time.Second, func(ctx context.Context, n *tailnet.Node) (any, error) { return n.Page(ctx, url) })
}

//export KomoTailnetResume
func KomoTailnetResume() *C.char {
	return call(5*time.Second, func(ctx context.Context, n *tailnet.Node) (any, error) { return true, n.Resume(ctx) })
}

//export KomoTailnetFree
func KomoTailnetFree(text *C.char) { C.free(unsafe.Pointer(text)) }
