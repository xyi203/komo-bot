//go:build !android

package tailnet

import "net"

func interfaceAddrs() []net.Addr {
	addrs, _ := net.InterfaceAddrs()
	return addrs
}
