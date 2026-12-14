package main

// Installing from the phone (docs/install-from-your-phone.md): on `serve <port> <key>` the helper
// listens on its tailnet node's port 80 and passes each request from the node's own Tailscale user
// (never a tagged device, another user, or a device shared in) to Sidelight on 127.0.0.1:<port>,
// with the run's key and the caller's IPv4 added. `stop` closes the listener; the helper runs on.

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httputil"
	"net/netip"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

type command struct {
	stop bool
	port int
	key  string
}

func parseCommand(line string) (command, error) {
	f := strings.Fields(line)
	switch {
	case len(f) == 1 && f[0] == "stop":
		return command{stop: true}, nil
	case len(f) == 3 && f[0] == "serve":
		port, err := strconv.Atoi(f[1])
		if err != nil || port < 1 || port > 65535 {
			return command{}, errors.New("bad port")
		}
		return command{port: port, key: f[2]}, nil
	}
	return command{}, errors.New("unknown command")
}

// allowed: the caller is a device of the node's own Tailscale user, and not a tagged device.
func allowed(self tailcfg.UserID, who *apitype.WhoIsResponse, err error) bool {
	if err != nil || who == nil || who.Node == nil || self == 0 {
		return false
	}
	return who.Node.User == self && !who.Node.IsTagged()
}

func callerIPv4(who *apitype.WhoIsResponse) (netip.Addr, bool) {
	if who == nil || who.Node == nil {
		return netip.Addr{}, false
	}
	for _, p := range who.Node.Addresses {
		if p.Addr().Is4() {
			return p.Addr(), true
		}
	}
	return netip.Addr{}, false
}

// cleanHeaders drops the headers only the helper may set (the key, the caller), whatever case a caller wrote them
// in; the page's own X-Sidelight-Page and X-Sidelight-Name pass.
func cleanHeaders(h http.Header) {
	for name := range h {
		switch http.CanonicalHeaderKey(name) {
		case "X-Sidelight-Key", "X-Sidelight-Caller":
			delete(h, name)
		}
	}
}

// gate checks each caller with WhoIs, then hands the request on.
type gate struct {
	lc   *local.Client
	key  string
	next http.Handler

	mu   sync.Mutex
	self tailcfg.UserID
}

func (g *gate) selfUser(ctx context.Context, fresh bool) tailcfg.UserID {
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.self == 0 || fresh {
		if st, err := g.lc.Status(ctx); err == nil && st.Self != nil {
			g.self = st.Self.UserID
		}
	}
	return g.self
}

func (g *gate) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	who, err := g.lc.WhoIs(r.Context(), r.RemoteAddr)
	ok := allowed(g.selfUser(r.Context(), false), who, err)
	if !ok && err == nil && who != nil && who.Node != nil && !who.Node.IsTagged() {
		// The node may have signed in again (a new user ID): read it once more before refusing.
		ok = allowed(g.selfUser(r.Context(), true), who, nil)
	}
	if !ok {
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		w.WriteHeader(http.StatusForbidden)
		io.WriteString(w, "Not allowed.\n")
		return
	}
	cleanHeaders(r.Header)
	r.Header.Set("X-Sidelight-Key", g.key)
	if ip, ok := callerIPv4(who); ok {
		r.Header.Set("X-Sidelight-Caller", ip.String())
	}
	g.next.ServeHTTP(w, r)
}

func proxyTo(port int) http.Handler {
	target := &url.URL{Scheme: "http", Host: net.JoinHostPort("127.0.0.1", strconv.Itoa(port))}
	return &httputil.ReverseProxy{
		Rewrite: func(pr *httputil.ProxyRequest) {
			pr.SetURL(target)
			pr.Out.Host = pr.In.Host // Sidelight checks the page's own address
		},
		FlushInterval: -1,
		ErrorLog:      discardLog, // its lines would name addresses
		ErrorHandler: func(w http.ResponseWriter, _ *http.Request, _ error) {
			w.WriteHeader(http.StatusBadGateway)
		},
	}
}

var discardLog = log.New(io.Discard, "", 0)

// server runs one `serve` at a time.
type server struct {
	ts  *tsnet.Server
	cur *http.Server
	// The listener, closed here too: http.Server.Close misses one its Serve goroutine hasn't taken up yet, which
	// would leave port 80 taken for the next serve.
	ln net.Listener
}

func (s *server) start(c command) error {
	s.stopServing()
	lc, err := s.ts.LocalClient()
	if err != nil {
		return err
	}
	ln, err := s.ts.Listen("tcp", ":80")
	if err != nil {
		return err
	}
	g := &gate{lc: lc, key: c.key, next: proxyTo(c.port)}
	hs := &http.Server{Handler: g, ReadHeaderTimeout: 20 * time.Second, ErrorLog: discardLog}
	s.cur, s.ln = hs, ln
	go hs.Serve(ln)
	return nil
}

func (s *server) stopServing() {
	if s.cur != nil {
		s.cur.Close()
		s.ln.Close()
		s.cur, s.ln = nil, nil
	}
}

// commands reads line commands from in until it closes, answering each on out as one JSON line.
func commands(ts *tsnet.Server, in io.Reader, out io.Writer) {
	s := &server{ts: ts}
	defer s.stopServing()
	answer := func(m map[string]string) {
		line, _ := json.Marshal(m)
		fmt.Fprintf(out, "%s\n", line)
	}
	sc := bufio.NewScanner(in)
	for sc.Scan() {
		c, err := parseCommand(sc.Text())
		switch {
		case err != nil:
			answer(map[string]string{"error": err.Error()})
		case c.stop:
			s.stopServing()
			answer(map[string]string{"stop": "ok"})
		default:
			if err := s.start(c); err != nil {
				answer(map[string]string{"serve": "error", "why": redact(err.Error())})
			} else {
				answer(map[string]string{"serve": "ok"})
			}
		}
	}
}
