package main

import (
	"context"
	"encoding/json"
	"io"
	"mime"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"path/filepath"
	"strings"
	"time"

	"sidelight-api/internal/jobs"
)

// TLS normally terminates at a gateway. Never infer transport security from
// forwarding headers sent by the client. Browsers supply their own Origin.
// Native clients use Bearer without Origin and must validate server TLS.
func accountOrigin(r *http.Request) bool {
	origins := r.Header.Values("Origin")
	if len(origins) == 0 {
		scheme, _, _ := strings.Cut(r.Header.Get("Authorization"), " ")
		return strings.EqualFold(scheme, "Bearer")
	}
	if len(origins) != 1 {
		return false
	}
	u, err := url.Parse(origins[0])
	if err != nil || u.Host == "" || !strings.EqualFold(u.Host, r.Host) || u.User != nil || u.Path != "" || u.RawQuery != "" || u.Fragment != "" {
		return false
	}
	addr, _ := netip.ParseAddr(u.Hostname())
	return u.Scheme == "https" || (u.Scheme == "http" && (u.Hostname() == "localhost" || addr.IsLoopback()))
}

func (a *api) accounts(w http.ResponseWriter, r *http.Request) {
	relayControl[jobs.AccountRequest, jobs.AccountReply](a, w, r, jobs.AccountSocket, func(req jobs.AccountRequest, out jobs.AccountReply) bool {
		return out.Valid(req.Action) && (out.Status != "challenge" || out.ChallengeID != "")
	})
}
func (a *api) setup(w http.ResponseWriter, r *http.Request) {
	relayControl[jobs.SetupRequest, jobs.SetupReply](a, w, r, jobs.SetupSocket, func(req jobs.SetupRequest, out jobs.SetupReply) bool { return out.Valid(req.Action) })
}
func relayControl[Q interface{ Valid() bool }, R any](a *api, w http.ResponseWriter, r *http.Request, socket string, valid func(Q, R) bool) {
	if !accountOrigin(r) {
		problem(w, 403, "secure_origin_required", "Use the server’s HTTPS address or localhost.")
		return
	}
	if a.spool == "" {
		problem(w, 501, "worker_unavailable", pending)
		return
	}
	typ, _, err := mime.ParseMediaType(r.Header.Get("Content-Type"))
	var req Q
	data, readErr := io.ReadAll(http.MaxBytesReader(w, r.Body, jobs.MaxAccountRequest))
	if r.URL.RawQuery != "" || err != nil || typ != "application/json" || readErr != nil || !jobs.DecodeControl(data, &req) || !req.Valid() {
		problem(w, 400, "invalid_request", "Check the action and required fields.")
		return
	}
	// Do not proxy headers, raw input, errors, or any part of a failed reply.
	ctx, cancel := context.WithTimeout(r.Context(), jobs.AccountTimeout+5*time.Second)
	defer cancel()
	var dialer net.Dialer
	conn, err := dialer.DialContext(ctx, "unix", filepath.Join(a.spool, socket))
	if err != nil {
		problem(w, 503, "worker_unavailable", "Check that the device worker is running.")
		return
	}
	defer conn.Close()
	stop := context.AfterFunc(ctx, func() { conn.Close() })
	defer stop()
	deadline, _ := ctx.Deadline()
	if conn.SetDeadline(deadline) != nil || json.NewEncoder(conn).Encode(req) != nil {
		problem(w, 503, "worker_unavailable", "The request could not be sent.")
		return
	}
	var out R
	data, err = io.ReadAll(io.LimitReader(conn, jobs.MaxAccountReply+1))
	if err != nil || len(data) > jobs.MaxAccountReply || !jobs.DecodeControl(data, &out) || !valid(req, out) {
		problem(w, 502, "unconfirmed", "No valid worker response. Check the current state before trying again.")
		return
	}
	reply(w, 200, out)
}
