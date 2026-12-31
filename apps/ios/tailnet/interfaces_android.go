package tailnet

// #include <ifaddrs.h>
// #include <net/if.h>
// #include <netinet/in.h>
import "C"

import (
	"net"
	"unsafe"
)

// 安卓不让 App 用 Go 标准库列网卡的办法（netlink），系统的 getifaddrs 可以。
func interfaceAddrs() []net.Addr {
	var list *C.struct_ifaddrs
	if rc, _ := C.getifaddrs(&list); rc != 0 {
		return nil
	}
	defer C.freeifaddrs(list)

	var out []net.Addr
	for ifa := list; ifa != nil; ifa = ifa.ifa_next {
		if ip := address(ifa.ifa_addr); ip != nil && ifa.ifa_flags&C.IFF_UP != 0 {
			out = append(out, &net.IPNet{IP: ip})
		}
	}
	return out
}

func address(sa *C.struct_sockaddr) net.IP {
	if sa == nil {
		return nil
	}
	switch sa.sa_family {
	case C.AF_INET:
		return C.GoBytes(unsafe.Pointer(&(*C.struct_sockaddr_in)(unsafe.Pointer(sa)).sin_addr), 4)
	case C.AF_INET6:
		return C.GoBytes(unsafe.Pointer(&(*C.struct_sockaddr_in6)(unsafe.Pointer(sa)).sin6_addr), 16)
	}
	return nil
}
