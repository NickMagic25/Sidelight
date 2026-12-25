package main

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"regexp"
	"strings"
	"time"
)

// Source addresses are untrusted, including every Location, feed download and
// GitHub asset URL. Never copy incoming credentials or use a system proxy.
// Resolve once per connection and dial a vetted IP directly. The original DNS
// name remains in the request for TLS verification.
var (
	dnsLabel        = regexp.MustCompile(`^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?$`)
	dnsSuffix       = regexp.MustCompile(`^[a-zA-Z][a-zA-Z0-9-]*$`)
	ipv6Unicast     = netip.MustParsePrefix("2000::/3")
	specialNetworks = []netip.Prefix{
		// Conservative exclusions beyond IsGlobalUnicast and IsPrivate.
		netip.MustParsePrefix("0.0.0.0/8"), netip.MustParsePrefix("100.64.0.0/10"),
		netip.MustParsePrefix("168.63.129.16/32"), // Azure platform endpoint
		netip.MustParsePrefix("192.0.0.0/24"), netip.MustParsePrefix("192.0.2.0/24"),
		netip.MustParsePrefix("192.31.196.0/24"), netip.MustParsePrefix("192.52.193.0/24"),
		netip.MustParsePrefix("192.88.99.0/24"), netip.MustParsePrefix("192.175.48.0/24"),
		netip.MustParsePrefix("198.18.0.0/15"), netip.MustParsePrefix("198.51.100.0/24"),
		netip.MustParsePrefix("203.0.113.0/24"), netip.MustParsePrefix("240.0.0.0/4"),
		netip.MustParsePrefix("2001::/23"), netip.MustParsePrefix("2001:db8::/32"),
		netip.MustParsePrefix("2002::/16"), netip.MustParsePrefix("2620:4f:8000::/48"),
		netip.MustParsePrefix("3fff::/20"),
	}
)

func publicSourceIP(ip netip.Addr) bool {
	if !ip.IsGlobalUnicast() || ip.IsPrivate() || ip.Zone() != "" || ip.Is6() && !ipv6Unicast.Contains(ip) {
		return false
	}
	for _, p := range specialNetworks {
		if p.Contains(ip) {
			return false
		}
	}
	return true
}

func sourceHost(host string) bool {
	labels := strings.Split(strings.ToLower(host), ".")
	suffix := labels[len(labels)-1]
	if len(host) > 253 || len(labels) < 2 || !dnsSuffix.MatchString(suffix) {
		return false
	}
	switch suffix {
	case "localhost", "local", "internal", "arpa", "onion", "home", "lan":
		return false
	}
	for _, part := range labels {
		if !dnsLabel.MatchString(part) {
			return false
		}
	}
	return true
}

func sourceLink(raw string, userInput bool) *url.URL {
	if len(raw) > 8192 || strings.ContainsAny(raw, " \t\n\r\\#") ||
		userInput && (len(raw) > 2048 || strings.Contains(raw, "?")) {
		return nil
	}
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.User != nil || !sourceHost(u.Hostname()) ||
		(u.Host != u.Hostname() && u.Host != u.Hostname()+":443") {
		return nil
	}
	return u
}

func publicSourceAddresses(ips []netip.Addr) bool {
	// A split answer can also indicate an internal service. Deny the whole
	// request even if one of its other addresses would have passed.
	for _, ip := range ips {
		if !publicSourceIP(ip) {
			return false
		}
	}
	return len(ips) > 0
}

func dialSource(ctx context.Context, _, addr string) (net.Conn, error) {
	host, port, err := net.SplitHostPort(addr)
	if err != nil || port != "443" || !sourceHost(host) {
		return nil, invalidLink
	}
	ctx, cancel := context.WithTimeout(ctx, 12*time.Second)
	defer cancel()
	ips, err := net.DefaultResolver.LookupNetIP(ctx, "ip", host+".")
	if err != nil {
		return nil, unreachableSource
	}
	if !publicSourceAddresses(ips) {
		return nil, invalidLink
	}
	dialer := net.Dialer{Timeout: 4 * time.Second}
	for _, ip := range ips {
		c, err := dialer.DialContext(ctx, "tcp", net.JoinHostPort(ip.String(), "443"))
		if err == nil {
			return c, nil
		}
	}
	return nil, unreachableSource
}

func newSourceClient() *http.Client {
	return &http.Client{
		Transport: &http.Transport{
			DialContext:            dialSource,
			DisableCompression:     true,
			DisableKeepAlives:      true,
			TLSHandshakeTimeout:    10 * time.Second,
			ResponseHeaderTimeout:  20 * time.Second,
			MaxResponseHeaderBytes: 64 << 10,
		},
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if len(via) > 5 || sourceLink(req.URL.String(), false) == nil {
				return invalidLink
			}
			req.Header.Del("Referer")
			return nil
		},
		Timeout: 15 * time.Minute,
	}
}

func (s *sourceStore) fetch(ctx context.Context, link string) (*http.Response, error) {
	if sourceLink(link, false) == nil {
		return nil, invalidLink
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return nil, invalidLink
	}
	req.Header.Set("User-Agent", "Sidelight")
	res, err := s.client.Do(req)
	if err != nil {
		// Fetch errors can contain the full redirect URL including a signed
		// query. They must never reach a response, a log or the source file.
		if errors.Is(err, invalidLink) {
			return nil, invalidLink
		}
		return nil, unreachableSource
	}
	if enc := res.Header.Get("Content-Encoding"); res.StatusCode != http.StatusOK ||
		(enc != "" && !strings.EqualFold(enc, "identity")) {
		res.Body.Close()
		return nil, unreachableSource
	}
	return res, nil
}

func (s *sourceStore) metadata(ctx context.Context, link string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	res, err := s.fetch(ctx, link)
	if err != nil {
		return nil, err
	}
	defer res.Body.Close()
	const max = 20_000_000
	if res.ContentLength > max {
		return nil, sourceTooLarge
	}
	data, err := io.ReadAll(io.LimitReader(res.Body, max+1))
	if err != nil {
		return nil, unreachableSource
	}
	if len(data) > max {
		return nil, sourceTooLarge
	}
	return data, nil
}
