package main

import "C"

import (
	"context"
	"time"

	"komo/tailnet"
)

// KomoTailnetNetworkChanged 收新的默认网卡名，断网时为空。
//
//export KomoTailnetNetworkChanged
func KomoTailnetNetworkChanged(name *C.char) *C.char {
	iface := C.GoString(name)
	return call(5*time.Second, func(_ context.Context, n *tailnet.Node) (any, error) {
		n.NetworkChanged(iface)
		return true, nil
	})
}
