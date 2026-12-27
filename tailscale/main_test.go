package main

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/types/views"
)

type fakeWho struct{ reply *apitype.WhoIsResponse }

func (f fakeWho) WhoIs(context.Context, string) (*apitype.WhoIsResponse, error) { return f.reply, nil }

func who(login string, tags ...string) fakeWho {
	return fakeWho{&apitype.WhoIsResponse{
		Node:        &tailcfg.Node{Tags: tags},
		UserProfile: &tailcfg.UserProfile{LoginName: login},
	}}
}

// 转给 Gateway 的请求：账号按连接问来的算，来人自己写的头不算，Host 原样。
func TestForwardedIdentity(t *testing.T) {
	var got *http.Request
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		got = r
		_, _ = io.WriteString(w, "ok")
	}))
	defer gateway.Close()
	for _, test := range []struct {
		who  fakeWho
		want []string
	}{
		{who("me@example.com"), []string{"me@example.com"}},
		{who("tagged-devices", "tag:server"), nil},
	} {
		g := &gate{client: test.who, cfg: config{Target: gateway.URL, Secret: "s"}}
		request := httptest.NewRequest("GET", "http://komo.tail.ts.net/a%2Fb?x=1", nil)
		request.Header["Komo-Tailscale-Login"] = []string{"evil"}
		request.Header["komo_tailscale_login"] = []string{"evil"}
		request.Header.Set("Komo-Tailscale-Secret", "guess")
		request.Header.Set("Origin", "https://komo.tail.ts.net")

		early := httptest.NewRecorder()
		g.ServeHTTP(early, request)
		if early.Code != http.StatusServiceUnavailable {
			t.Fatalf("还没好就放进来了：%d", early.Code)
		}
		g.allow("komo.tail.ts.net")
		g.ServeHTTP(httptest.NewRecorder(), request)
		logins := append(got.Header.Values("Komo-Tailscale-Login"), got.Header.Values("Komo_tailscale_login")...)
		if len(logins) != len(test.want) || (len(logins) == 1 && logins[0] != test.want[0]) {
			t.Errorf("账号 %q，应为 %q", logins, test.want)
		}
		if secrets := got.Header.Values("Komo-Tailscale-Secret"); len(secrets) != 1 || secrets[0] != "s" {
			t.Errorf("密钥 %q", secrets)
		}
		if got.Host != "komo.tail.ts.net" || got.RequestURI != "/a%2Fb?x=1" || got.Header.Get("Origin") == "" {
			t.Errorf("请求被改了：%s %s", got.Host, got.RequestURI)
		}
	}
}

func TestDescribe(t *testing.T) {
	self := func(tags ...string) *ipnstate.Status {
		peer := &ipnstate.PeerStatus{DNSName: "Komo.Tail.ts.net.", UserID: 1}
		if tags != nil {
			view := views.SliceOf(tags)
			peer.Tags = &view
		}
		return &ipnstate.Status{
			BackendState: "Running",
			Self:         peer,
			User:         map[tailcfg.UserID]tailcfg.UserProfile{1: {LoginName: "me@example.com"}},
		}
	}
	for _, test := range []struct {
		status *ipnstate.Status
		want   status
	}{
		{&ipnstate.Status{BackendState: "NoState"}, status{State: "starting"}},
		{&ipnstate.Status{BackendState: "NeedsLogin", AuthURL: "https://a"}, status{State: "sign_in", URL: "https://a"}},
		{&ipnstate.Status{BackendState: "NeedsMachineAuth"}, status{State: "approval"}},
		{self(), status{State: "ready", Name: "komo.tail.ts.net", Login: "me@example.com"}},
	} {
		if got := describe(test.status); got != test.want {
			t.Errorf("%s：%+v", test.status.BackendState, got)
		}
	}
	if got := describe(self("tag:x")); got.State != "failed" {
		t.Errorf("带标签的设备：%+v", got)
	}
}
