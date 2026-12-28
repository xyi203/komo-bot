package tailnet

// #include <ifaddrs.h>
// #include <net/if.h>
// #include <netinet/in.h>
import "C"

import (
	"net"
	"unsafe"

	"tailscale.com/net/netmon"
)

// 安卓不让 App 用 Go 标准库列网卡的办法（netlink），系统的 getifaddrs 可以。
func init() { netmon.RegisterInterfaceGetter(interfaces) }

func interfaces() ([]netmon.Interface, error) {
	var list *C.struct_ifaddrs
	if rc, err := C.getifaddrs(&list); rc != 0 {
		return nil, err
	}
	defer C.freeifaddrs(list)

	var out []netmon.Interface
	byName := map[string]int{}
	for ifa := list; ifa != nil; ifa = ifa.ifa_next {
		name := C.GoString(ifa.ifa_name)
		i, seen := byName[name]
		if !seen {
			i = len(out)
			byName[name] = i
			out = append(out, netmon.Interface{
				Interface: &net.Interface{Index: int(C.if_nametoindex(ifa.ifa_name)), MTU: 1500, Name: name, Flags: flags(uint(ifa.ifa_flags))},
				// 非 nil 才会用这里的地址，不去问标准库。
				AltAddrs: []net.Addr{},
			})
		}
		if ip, mask := address(ifa.ifa_addr), address(ifa.ifa_netmask); ip != nil && len(ip) == len(mask) {
			out[i].AltAddrs = append(out[i].AltAddrs, &net.IPNet{IP: ip, Mask: net.IPMask(mask)})
		}
	}
	return out, nil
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

func flags(raw uint) (f net.Flags) {
	for bit, flag := range map[uint]net.Flags{
		C.IFF_UP: net.FlagUp, C.IFF_RUNNING: net.FlagRunning, C.IFF_BROADCAST: net.FlagBroadcast,
		C.IFF_LOOPBACK: net.FlagLoopback, C.IFF_POINTOPOINT: net.FlagPointToPoint, C.IFF_MULTICAST: net.FlagMulticast,
	} {
		if raw&bit != 0 {
			f |= flag
		}
	}
	return f
}

// NetworkChanged 在系统换了默认网络时调，name 是新网络的网卡，断网时为空。
// 安卓上 Tailscale 自己十分钟才看一次网络，要靠这里告诉它。
func (n *Node) NetworkChanged(name string) {
	netmon.UpdateLastKnownDefaultRouteInterface(name)
	if monitor, ok := n.srv.Sys().NetMon.GetOK(); ok {
		monitor.InjectEvent()
	}
}
