package main

import (
	"crypto/subtle"
	"net/http"
	"strings"
)

// Authenticate before ServeMux can redirect or match a protected route.
// Bearer is for native clients. Browsers also send Basic credentials
// automatically, so writes require a same-origin request and a custom header.
func authenticate(token string, next http.Handler) http.Handler {
	origin := http.NewCrossOriginProtection()
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		h := w.Header()
		h.Set("Cache-Control", "no-store")
		h.Set("X-Content-Type-Options", "nosniff")
		h.Set("Referrer-Policy", "no-referrer")
		h.Set("Cross-Origin-Resource-Policy", "same-origin")
		// The monitor and schema reader need no credential. Match the literal
		// path and method before any URL cleaning or route expansion.
		path := r.URL.EscapedPath()
		if (r.Method == http.MethodGet || r.Method == http.MethodHead) && (path == "/healthz" || path == "/api/v1/openapi.json") {
			next.ServeHTTP(w, r)
			return
		}
		scheme, key, _ := strings.Cut(r.Header.Get("Authorization"), " ")
		basic := strings.EqualFold(scheme, "Basic")
		valid := strings.EqualFold(scheme, "Bearer")
		if basic {
			user, password, ok := r.BasicAuth()
			valid = ok && user == "sidelight"
			key = password
		}
		if token == "" || len(r.Header.Values("Authorization")) != 1 || !valid ||
			subtle.ConstantTimeCompare([]byte(key), []byte(token)) != 1 {
			// Only interactive paths need a browser sign-in dialog.
			if r.URL.Path == "/api/v1/session" || strings.HasSuffix(r.URL.Path, "/ipa") {
				h.Set("WWW-Authenticate", `Basic realm="Sidelight"`)
			} else {
				h.Set("WWW-Authenticate", "Bearer")
			}
			problem(w, 401, "unauthorized", "Enter a valid server token.")
			return
		}
		if r.Method != http.MethodGet && r.Method != http.MethodHead &&
			(origin.Check(r) != nil || (basic && r.Header.Get("X-Sidelight-Client") != "web")) {
			problem(w, 403, "forbidden", "Use the same-origin web client or a bearer token.")
			return
		}
		next.ServeHTTP(w, r)
	})
}
