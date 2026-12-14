package main

import (
	"errors"
	"net/http"
	"net/netip"
	"strings"
	"testing"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

func whoIs(user tailcfg.UserID, tags []string, addrs ...string) *apitype.WhoIsResponse {
	n := &tailcfg.Node{User: user, Tags: tags}
	for _, a := range addrs {
		n.Addresses = append(n.Addresses, netip.MustParsePrefix(a))
	}
	return &apitype.WhoIsResponse{Node: n}
}

func TestAllowedSameUserOnly(t *testing.T) {
	const self tailcfg.UserID = 7
	cases := []struct {
		name string
		who  *apitype.WhoIsResponse
		err  error
		want bool
	}{
		{"same user", whoIs(7, nil), nil, true},
		{"another user", whoIs(8, nil), nil, false},
		{"tagged device", whoIs(7, []string{"tag:server"}), nil, false},
		{"WhoIs failed", whoIs(7, nil), errors.New("no peer"), false},
		{"no answer", nil, nil, false},
		{"no node", &apitype.WhoIsResponse{}, nil, false},
	}
	for _, c := range cases {
		if got := allowed(self, c.who, c.err); got != c.want {
			t.Errorf("%s: allowed = %v, want %v", c.name, got, c.want)
		}
	}
	if allowed(0, whoIs(0, nil), nil) {
		t.Error("an unknown self user must refuse everyone")
	}
}

func TestCallerIPv4(t *testing.T) {
	ip, ok := callerIPv4(whoIs(7, nil, "fd7a:115c:a1e0::1/128", "100.64.0.5/32"))
	if !ok || ip.String() != "100.64.0.5" {
		t.Fatalf("callerIPv4 = %v %v", ip, ok)
	}
	if _, ok := callerIPv4(whoIs(7, nil, "fd7a:115c:a1e0::1/128")); ok {
		t.Fatal("no IPv4 should give none")
	}
}

func TestCleanHeaders(t *testing.T) {
	h := http.Header{}
	h.Set("X-Sidelight-Key", "planted")
	h["x-sidelight-caller"] = []string{"100.1.1.1"} // not in canonical form
	h.Set("X-Other", "kept")
	h.Set("X-Sidelight-Page", "1") // the page's own mark must reach Sidelight
	cleanHeaders(h)
	for name := range h {
		if k := strings.ToLower(name); k == "x-sidelight-key" || k == "x-sidelight-caller" {
			t.Fatalf("%s left in", name)
		}
	}
	if h.Get("X-Other") != "kept" || h.Get("X-Sidelight-Page") != "1" {
		t.Fatalf("too much removed: %v", h)
	}
}

func TestParseCommand(t *testing.T) {
	c, err := parseCommand("serve 8080 abc")
	if err != nil || c.stop || c.port != 8080 || c.key != "abc" {
		t.Fatalf("serve: %+v %v", c, err)
	}
	if c, err := parseCommand("stop"); err != nil || !c.stop {
		t.Fatalf("stop: %+v %v", c, err)
	}
	for _, bad := range []string{"serve x y", "serve 0 k", "serve 70000 k", "serve 1", "bogus", ""} {
		if _, err := parseCommand(bad); err == nil {
			t.Errorf("%q accepted", bad)
		}
	}
}

func TestCommandsAnswerEachLine(t *testing.T) {
	var out strings.Builder
	commands(nil, strings.NewReader("stop\nbogus\nserve 1\n"), &out)
	want := "{\"stop\":\"ok\"}\n{\"error\":\"unknown command\"}\n{\"error\":\"unknown command\"}\n"
	if out.String() != want {
		t.Fatalf("answers:\n%s", out.String())
	}
}

// A real node, signed out: on, off and on again at once, many times, each answered "ok" (a listener left open by an
// off that came before Serve began would leave port 80 taken).
func TestServeStopServeAtOnce(t *testing.T) {
	ts := &tsnet.Server{Dir: t.TempDir(), Hostname: "sidelight-test", Ephemeral: true, Logf: func(string, ...any) {}}
	defer ts.Close()
	var in strings.Builder
	for range 50 {
		in.WriteString("serve 9 k3y\nstop\n")
	}
	in.WriteString("serve 9 k3y\n")
	var out strings.Builder
	commands(ts, strings.NewReader(in.String()), &out)
	if n := strings.Count(out.String(), "{\"serve\":\"ok\"}"); n != 51 {
		t.Fatalf("%d of 51 serves ok:\n%s", n, out.String())
	}
}
