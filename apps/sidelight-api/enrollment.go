package main

import (
	"io"
	"net"
	"net/http"
	"path/filepath"
	"strings"
	"time"
)

const enrollmentProtocol = "sidelight-enrollment-v1"

// Only an operator-started, single-use receiver opens this socket. The desktop
// supplies one control and two data streams over the authenticated HTTPS origin.
// No desktop trust files or worker credentials pass through the web client.
func (a *api) enrollment(w http.ResponseWriter, r *http.Request) {
	if _, _, basic := r.BasicAuth(); basic || r.Header.Get("Origin") != "" {
		problem(w, 403, "desktop_required", "Enrollment requires the desktop client’s bearer token.")
		return
	}
	if r.ProtoMajor != 1 || r.ProtoMinor != 1 || r.ContentLength != 0 ||
		!strings.EqualFold(r.Header.Get("Connection"), "Upgrade") ||
		r.Header.Get("Upgrade") != enrollmentProtocol {
		problem(w, 400, "upgrade_required", "Use the desktop app with an HTTP/1.1 upgrade.")
		return
	}
	if a.spool == "" || a.relays.Add(1) > 3 {
		if a.spool != "" {
			a.relays.Add(-1)
		}
		problem(w, 409, "receiver_unavailable", "Start a new enrollment on the worker.")
		return
	}
	defer a.relays.Add(-1)
	dialer := net.Dialer{Timeout: 2 * time.Second}
	receiver, err := dialer.DialContext(r.Context(), "unix", filepath.Join(a.spool, "enroll.sock"))
	if err != nil {
		problem(w, 409, "receiver_unavailable", "Start a new enrollment on the worker.")
		return
	}
	defer receiver.Close()
	desktop, buf, err := http.NewResponseController(w).Hijack()
	if err != nil {
		return
	}
	defer desktop.Close()
	until := time.Now().Add(3 * time.Minute)
	if desktop.SetDeadline(until) != nil || receiver.SetDeadline(until) != nil {
		return
	}
	_, err = buf.WriteString("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: " + enrollmentProtocol + "\r\nCache-Control: no-store\r\n\r\n")
	if err != nil || buf.Flush() != nil {
		return
	}
	// Preserve any bytes already read by net/http. At the first EOF end both
	// directions, so a cancelled setup never leaves a detached USB relay.
	done := make(chan struct{}, 2)
	go func() { io.Copy(receiver, buf.Reader); done <- struct{}{} }()
	go func() { io.Copy(desktop, receiver); done <- struct{}{} }()
	<-done
	desktop.Close()
	receiver.Close()
	<-done
}
