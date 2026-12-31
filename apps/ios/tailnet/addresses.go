package tailnet

import (
	"net"
	"net/netip"
)

// localAddresses 是这台手机网卡上的地址：和家里在同一个网络时照它们直接连。
func localAddresses() (v4, v6 []netip.Addr) {
	for _, addr := range interfaceAddrs() {
		one, ok := addr.(*net.IPNet)
		if !ok {
			continue
		}
		ip, ok := netip.AddrFromSlice(one.IP)
		if ip = ip.Unmap(); !ok || ip.IsLoopback() || ip.IsLinkLocalUnicast() {
			continue
		}
		if ip.Is4() {
			v4 = append(v4, ip)
		} else {
			v6 = append(v6, ip)
		}
	}
	return v4, v6
}
