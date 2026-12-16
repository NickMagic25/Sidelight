// sidelight-tailnet: Sidelight's Tailscale node (tsnet), started by Sidelight while
// "Refresh from anywhere" is on. It prints one JSON line with its loopback address
// and two passwords, then runs until its standard input closes. Lines on standard input:
// `serve <port> <key>` and `stop` (serve.go), each answered with one JSON line.
//
//	sidelight-tailnet --state <folder> --hostname <name>
//
// Exit codes: 0 after standard input closed, 2 bad arguments, 1 a start failure
// (one line on standard error; "state folder in use" when another copy holds it).
package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"syscall"

	"tailscale.com/envknob"
	"tailscale.com/tsnet"
)

var (
	linkRE  = regexp.MustCompile(`https?://\S+`)
	emailRE = regexp.MustCompile(`[^\s<>"';,]+@[^\s<>"';,]+`)
)

// redact keeps login links (and any other address) and the account's email out of anything printed.
func redact(s string) string {
	return emailRE.ReplaceAllString(linkRE.ReplaceAllString(s, "<link>"), "<email>")
}

func fail(code int, format string, a ...any) {
	fmt.Fprintln(os.Stderr, redact(fmt.Sprintf(format, a...)))
	os.Exit(code)
}

func main() {
	flags := flag.NewFlagSet("sidelight-tailnet", flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	state := flags.String("state", "", "state folder")
	hostname := flags.String("hostname", "", "node name")
	if err := flags.Parse(os.Args[1:]); err != nil || *state == "" || *hostname == "" || flags.NArg() != 0 {
		fail(2, "usage: sidelight-tailnet --state <folder> --hostname <name>")
	}

	// No log upload to Tailscale, whatever else happens.
	envknob.SetNoLogsNoSupport()

	dir, err := filepath.Abs(*state)
	if err != nil {
		fail(1, "state folder: %v", err)
	}
	if err := os.MkdirAll(dir, 0o700); err != nil {
		fail(1, "state folder: %v", err)
	}
	_ = os.Chmod(dir, 0o700)

	release, err := lockState(filepath.Join(dir, "helper.lock"))
	if err != nil {
		if errors.Is(err, errInUse) {
			fail(1, "state folder in use")
		}
		fail(1, "state folder lock: %v", err)
	}
	defer release()

	discard := func(string, ...any) {}
	logf := discard
	if os.Getenv("SIDELIGHT_TAILNET_DEBUG") == "1" {
		std := log.New(os.Stderr, "", log.LstdFlags)
		logf = func(format string, a ...any) { std.Print(redact(fmt.Sprintf(format, a...))) }
	}

	srv := &tsnet.Server{Dir: dir, Hostname: *hostname, Logf: logf, UserLogf: logf}
	if err := srv.Start(); err != nil {
		fail(1, "start: %v", err)
	}
	addr, proxyCred, apiCred, err := srv.Loopback()
	if err != nil {
		srv.Close()
		fail(1, "loopback: %v", err)
	}
	line, _ := json.Marshal(map[string]string{"addr": addr, "proxy_cred": proxyCred, "localapi_cred": apiCred})
	if _, err := fmt.Fprintf(os.Stdout, "%s\n", line); err != nil {
		srv.Close()
		fail(1, "stdout: %v", err)
	}

	// Run until Sidelight's end of standard input closes (a quit or a crash), or a stop signal.
	done := make(chan struct{}, 2)
	go func() { commands(srv, os.Stdin, os.Stdout); done <- struct{}{} }()
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, os.Interrupt, syscall.SIGTERM)
	go func() { <-sig; done <- struct{}{} }()
	<-done
	srv.Close()
}
