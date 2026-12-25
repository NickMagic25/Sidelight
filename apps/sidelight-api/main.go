// The catalog is independent of the desktop app and the device worker.
package main

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"
)

const addr = ":8080"

func main() {
	if err := run(); err != nil {
		log.Fatal(err)
	}
}

func run() (result error) {
	command := "serve"
	if len(os.Args) == 2 {
		command = os.Args[1]
	}
	if len(os.Args) > 2 || (command != "serve" && command != "token" && command != "healthcheck") {
		return errors.New("usage: sidelight-api [serve|token|healthcheck]")
	}
	if command == "healthcheck" {
		req, err := http.NewRequest(http.MethodGet, "http://127.0.0.1"+addr+"/healthz", nil)
		if err != nil {
			return err
		}
		client := &http.Client{Timeout: 2 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		}}
		res, err := client.Do(req)
		if err != nil {
			return err
		}
		defer res.Body.Close()
		if res.StatusCode != http.StatusOK {
			return errors.New("API unavailable")
		}
		return nil
	}

	root := os.Getenv("SIDELIGHT_DATA_DIR")
	if root == "" {
		root = "/data"
	}
	if command == "serve" {
		if err := os.MkdirAll(root, 0700); err != nil {
			return err
		}
		// Opening the library clears unfinished uploads. A second server
		// must never do that while the first one is using the volume.
		lock, err := lockVolume(root)
		if err != nil {
			return err
		}
		defer lock.Close()
	}
	token, err := accessToken(root, os.Getenv("SIDELIGHT_TOKEN_FILE"), command == "serve")
	if err != nil {
		return err
	}
	if command == "token" {
		fmt.Println(token)
		return nil
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	store, err := openLibrary(root)
	if err != nil {
		return fmt.Errorf("open library: %w", err)
	}

	// Retire the S3 writer marker after the server drains, including a
	// failed startup. Close refuses to retire a writer still using storage.
	defer func() { result = errors.Join(result, store.Close()) }()

	manager, err := openManager(root, os.Getenv("SIDELIGHT_JOBS_DIR"))
	if err != nil {
		return fmt.Errorf("open operation history: %w", err)
	}
	defer manager.close()
	handler, err := routesWithManager(store, token, maxIPA, manager)
	if err != nil {
		return fmt.Errorf("load distribution defaults: %w", err)
	}
	defer manager.start(ctx)()
	defer manager.api.startSources(ctx)()
	listen := addr
	if os.Getenv("SIDELIGHT_API_LOOPBACK") == "1" {
		listen = "127.0.0.1" + addr
	}
	server := &http.Server{
		Addr:                         listen,
		Handler:                      handler,
		ReadHeaderTimeout:            10 * time.Second,
		ReadTimeout:                  30 * time.Minute,
		WriteTimeout:                 30 * time.Minute,
		IdleTimeout:                  1 * time.Minute,
		MaxHeaderBytes:               32 << 10,
		DisableGeneralOptionsHandler: true,
	}
	done := make(chan error, 1)
	go func() { done <- server.ListenAndServe() }()
	select {
	case err := <-done:
		return err
	case <-ctx.Done():
		shutdown, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		return server.Shutdown(shutdown)
	}
}

func lockVolume(root string) (*os.File, error) {
	f, err := os.OpenFile(filepath.Join(root, "library.lock"), os.O_RDWR|os.O_CREATE, 0600)
	if err != nil {
		return nil, fmt.Errorf("open library lock: %w", err)
	}
	if err := syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		f.Close()
		return nil, fmt.Errorf("lock library (run one API per volume): %w", err)
	}
	return f, nil
}

// Publish a complete, synced token without ever replacing an existing file.
func createToken(root, path string) error {
	var secret [32]byte
	if _, err := rand.Read(secret[:]); err != nil {
		return err
	}
	f, err := os.CreateTemp(root, ".token-*")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	_, err = f.WriteString(hex.EncodeToString(secret[:]) + "\n")
	if err == nil {
		err = f.Sync()
	}
	if err := errors.Join(err, f.Close()); err != nil {
		return err
	}
	if err := os.Link(f.Name(), path); err != nil && !errors.Is(err, os.ErrExist) {
		return err
	}
	return nil
}

// Only the local owner CLI prints the token. A configured secret file must
// already exist. Never silently replace a missing or invalid managed secret.
func accessToken(root, managed string, create bool) (string, error) {
	path := managed
	if path == "" {
		path = filepath.Join(root, "api-token")
		info, err := os.Lstat(path)
		if create && errors.Is(err, os.ErrNotExist) {
			if err := createToken(root, path); err != nil {
				return "", err
			}
			info, err = os.Lstat(path)
		}
		if err != nil || !info.Mode().IsRegular() || info.Mode().Perm()&0077 != 0 {
			return "", errors.New("expected a private api-token file")
		}
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return "", fmt.Errorf("read token file: %w", err)
	}
	token := strings.TrimSpace(string(data))
	if len(token) != 64 {
		return "", errors.New("the token file must contain 64 hexadecimal characters")
	}
	if _, err := hex.DecodeString(token); err != nil {
		return "", errors.New("the token file must contain 64 hexadecimal characters")
	}
	return token, nil
}
