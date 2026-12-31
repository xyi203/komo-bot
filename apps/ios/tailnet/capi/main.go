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

// 一次只开一个地址。
var (
	accountMu  sync.Mutex
	account    *tailnet.Account
	accountURL string
)

func withAccount(f func(*tailnet.Account) (any, error)) *C.char {
	accountMu.Lock()
	a := account
	accountMu.Unlock()
	if a == nil {
		return reply(nil, errors.New("not started"))
	}
	return reply(f(a))
}

// KomoAccountProxy 收 AccountConfig 的 JSON，把代理对准那个地址并返回 ProxyInfo。
//
//export KomoAccountProxy
func KomoAccountProxy(config *C.char) *C.char {
	var cfg tailnet.AccountConfig
	if err := json.Unmarshal([]byte(C.GoString(config)), &cfg); err != nil {
		return reply(nil, err)
	}
	accountMu.Lock()
	defer accountMu.Unlock()
	if account == nil || accountURL != cfg.URL {
		next, err := tailnet.OpenAccount(cfg)
		if err != nil {
			return reply(nil, err)
		}
		if account != nil {
			account.Close()
		}
		account, accountURL = next, cfg.URL
	}
	return reply(account.Proxy())
}

// KomoAccountCheck 看 AccountConfig 里的地址是不是 Komo，不影响正开着的那个。
//
//export KomoAccountCheck
func KomoAccountCheck(config *C.char) *C.char {
	var cfg tailnet.AccountConfig
	if err := json.Unmarshal([]byte(C.GoString(config)), &cfg); err != nil {
		return reply(nil, err)
	}
	a, err := tailnet.OpenAccount(cfg)
	if err != nil {
		return reply(nil, err)
	}
	defer a.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	return reply(a.IsKomo(ctx), nil)
}

//export KomoAccountPage
func KomoAccountPage() *C.char {
	return withAccount(func(a *tailnet.Account) (any, error) {
		ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		return a.Page(ctx)
	})
}

// KomoAccountNewAddress 返回 Komo 换到的公开地址，没换就是空的。
//
//export KomoAccountNewAddress
func KomoAccountNewAddress() *C.char {
	return withAccount(func(a *tailnet.Account) (any, error) {
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
		defer cancel()
		return a.NewAddress(ctx), nil
	})
}

// KomoAccountSignedIn 收网页的登录 cookie（`名字=值`），没登录时为空。
//
//export KomoAccountSignedIn
func KomoAccountSignedIn(cookie *C.char) *C.char {
	value := C.GoString(cookie)
	return withAccount(func(a *tailnet.Account) (any, error) { a.SignedIn(value); return true, nil })
}

//export KomoAccountPause
func KomoAccountPause() *C.char {
	return withAccount(func(a *tailnet.Account) (any, error) { a.Pause(); return true, nil })
}

//export KomoAccountNetworkMoved
func KomoAccountNetworkMoved() *C.char {
	return withAccount(func(a *tailnet.Account) (any, error) { a.NetworkMoved(); return true, nil })
}

//export KomoTailnetFree
func KomoTailnetFree(text *C.char) { C.free(unsafe.Pointer(text)) }
