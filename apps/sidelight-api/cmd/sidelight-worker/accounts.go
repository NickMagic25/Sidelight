package main

import (
	"bufio"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net"
	"os"
	"os/exec"
	"sync"
	"time"

	"sidelight-api/internal/jobs"
)

const enrollBinary = "/usr/local/bin/sidelight-enroll"

// One process holds the Apple exchange across browser requests. Nothing about
// the challenge is durable. A worker restart means starting a fresh sign-in.
type flow struct {
	id      string
	cmd     *exec.Cmd
	stop    context.CancelFunc
	in      io.WriteCloser
	out     *bufio.Reader
	expires time.Time
}

func (f *flow) end() {
	f.stop()
	f.in.Close()
	_ = f.cmd.Wait()
}

func begin(ctx context.Context, command func(context.Context) *exec.Cmd) (*flow, error) {
	// Even a client that keeps asking for new codes cannot hold this forever.
	ctx, stop := context.WithTimeout(ctx, 15*time.Minute)
	cmd := command(ctx)
	in, err := cmd.StdinPipe()
	if err != nil {
		stop()
		return nil, err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		stop()
		in.Close()
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		stop()
		return nil, err
	}
	return &flow{cmd: cmd, stop: stop, in: in, out: bufio.NewReaderSize(out, jobs.MaxAccountReply+1)}, nil
}

func (f *flow) exchange(r jobs.AccountRequest) jobs.AccountReply {
	// The Rust helper never receives browser challenge IDs. Never include a
	// helper error, stderr or raw output in logs or in the API response.
	r.ChallengeID = ""
	timer := time.AfterFunc(jobs.AccountTimeout, f.stop)
	defer timer.Stop()
	var reply jobs.AccountReply
	if r.Action != "inventory" && json.NewEncoder(f.in).Encode(r) != nil {
		f.end()
		return jobs.AccountError("internal_error")
	}
	line, err := f.out.ReadSlice('\n')
	if err != nil || len(line) > jobs.MaxAccountReply || !jobs.DecodeControl(line, &reply) || !reply.Valid(r.Action) || reply.ChallengeID != "" {
		f.end()
		return jobs.AccountError("internal_error")
	}
	if reply.Status == "challenge" {
		var key [32]byte
		rand.Read(key[:])
		f.id = hex.EncodeToString(key[:])
		f.expires = time.Now().Add(3 * time.Minute)
		reply.ChallengeID = f.id
		return reply
	}
	f.in.Close()
	err = f.cmd.Wait()
	f.stop()
	if err != nil {
		return jobs.AccountError("internal_error")
	}
	return reply
}

type accountControl struct {
	// Signing can update the same machine state as login. Never overlap those
	// operations, even when a 2FA prompt is waiting on the user's device.
	mu      sync.Mutex
	pending *flow
	command func(context.Context, string) *exec.Cmd
}

func (c *accountControl) discard() {
	if c.pending != nil {
		c.pending.end()
		c.pending = nil
	}
}

func (c *accountControl) expire() {
	if c.pending != nil && !time.Now().Before(c.pending.expires) {
		c.discard()
	}
}

func (c *accountControl) handle(ctx, request context.Context, r jobs.AccountRequest) jobs.AccountReply {
	if !r.Valid() {
		return jobs.AccountError("invalid_request")
	}
	if !c.mu.TryLock() {
		return jobs.AccountError("busy")
	}
	defer c.mu.Unlock()
	c.expire()
	var f *flow
	if r.ChallengeID != "" {
		if c.pending == nil || c.pending.id != r.ChallengeID {
			return jobs.AccountError("challenge_expired")
		}
		f, c.pending = c.pending, nil
		if r.Action == "cancel" {
			f.end()
			r = jobs.AccountRequest{Action: "accounts"}
			f = nil
		}
	} else if r.Action == "login" {
		// The previous challenge response might never have reached the browser.
		c.discard()
	} else if c.pending != nil && r.Action != "accounts" {
		return jobs.AccountError("busy")
	}
	if f == nil {
		var err error
		f, err = begin(ctx, func(ctx context.Context) *exec.Cmd { return c.command(ctx, r.Action) })
		if err != nil {
			return jobs.AccountError("worker_unavailable")
		}
	}
	interrupted := context.AfterFunc(request, f.stop)
	reply := f.exchange(r)
	if !interrupted() && reply.Status == "challenge" {
		f.end()
		return jobs.AccountError("cancelled")
	}
	if reply.Status == "challenge" {
		c.pending = f
	}
	return reply
}

// The worker volume lock is already held. Only remove a stale socket, never
// replace a file or link. No TCP listener or API token exists in the worker.
func serveControl[Q interface{ Valid() bool }, R any](ctx context.Context, path string, handle func(context.Context, context.Context, Q) R) (func(), error) {
	if fi, err := os.Lstat(path); err == nil {
		if fi.Mode()&os.ModeSocket == 0 {
			return nil, errors.New("unexpected file at account socket")
		}
		if err = os.Remove(path); err != nil {
			return nil, err
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	l, err := net.Listen("unix", path)
	if err != nil {
		return nil, err
	}
	if err = os.Chmod(path, 0600); err != nil {
		l.Close()
		return nil, err
	}
	ctx, cancel := context.WithCancel(ctx)
	slots := make(chan struct{}, 4)
	var wg sync.WaitGroup
	wg.Go(func() {
		for {
			conn, err := l.Accept()
			if err != nil {
				return
			}
			select {
			case slots <- struct{}{}:
			default:
				conn.Close()
				continue
			}
			wg.Go(func() {
				defer func() { conn.Close(); <-slots }()
				if conn.SetDeadline(time.Now().Add(5*time.Second)) != nil {
					return
				}
				data, err := bufio.NewReaderSize(conn, jobs.MaxAccountRequest+1).ReadSlice('\n')
				var req Q
				if err != nil || !jobs.DecodeControl(data, &req) || !req.Valid() {
					return
				}
				if conn.SetDeadline(time.Now().Add(jobs.AccountTimeout+time.Second)) != nil {
					return
				}
				request, end := context.WithCancel(ctx)
				defer end()
				// One request per connection. Closing the HTTP request closes the API
				// end of this socket. Stop an in-flight login without waiting for Apple.
				go func() { var b [1]byte; _, _ = conn.Read(b[:]); end() }()
				reply := handle(ctx, request, req)
				_ = json.NewEncoder(conn).Encode(reply)
			})
		}
	})
	return func() { cancel(); l.Close(); wg.Wait() }, nil
}
