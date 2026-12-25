package main

import (
	"errors"
	"fmt"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"strings"

	"sidelight-api/internal/catalog"
)

func openLibrary(root string) (*catalog.Store, error) {
	switch os.Getenv("SIDELIGHT_STORAGE") {
	case "", "local":
		return catalog.Open(filepath.Join(root, "catalog"))
	case "s3":
		opts, err := s3Options()
		if err != nil {
			return nil, err
		}
		return catalog.OpenS3(filepath.Join(root, "staging"), opts)
	default:
		return nil, errors.New("SIDELIGHT_STORAGE must be local or s3")
	}
}

func s3Options() (catalog.S3Options, error) {
	opts := catalog.S3Options{
		Endpoint: os.Getenv("SIDELIGHT_S3_ENDPOINT"),
		Region:   os.Getenv("SIDELIGHT_S3_REGION"),
		Bucket:   os.Getenv("SIDELIGHT_S3_BUCKET"),
		Prefix:   os.Getenv("SIDELIGHT_S3_PREFIX"),
	}
	u, err := url.Parse(opts.Endpoint)
	if err != nil || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.ForceQuery ||
		u.Fragment != "" || (u.Path != "" && u.Path != "/") ||
		(u.Scheme != "https" && !(u.Scheme == "http" && os.Getenv("SIDELIGHT_S3_ALLOW_HTTP") == "true")) {
		return opts, errors.New("SIDELIGHT_S3_ENDPOINT must be an HTTPS origin with no credentials, path or query")
	}
	opts.Endpoint = strings.TrimSuffix(opts.Endpoint, "/")
	if opts.Prefix == "" {
		opts.Prefix = "sidelight"
	}
	if !regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._/-]{0,254}$`).MatchString(opts.Prefix) ||
		path.Clean(opts.Prefix) != opts.Prefix {
		return opts, errors.New("invalid SIDELIGHT_S3_PREFIX, use a dedicated relative key prefix without trailing slash")
	}
	if !regexp.MustCompile(`^[a-zA-Z0-9._-]+$`).MatchString(opts.Region) ||
		!regexp.MustCompile(`^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$`).MatchString(opts.Bucket) {
		return opts, errors.New("provide a region and a valid S3 bucket name")
	}
	if opts.AccessKey, err = secretFile("SIDELIGHT_S3_ACCESS_KEY_FILE"); err != nil {
		return catalog.S3Options{}, err
	}
	if opts.SecretKey, err = secretFile("SIDELIGHT_S3_SECRET_KEY_FILE"); err != nil {
		return catalog.S3Options{}, err
	}
	return opts, nil
}

func secretFile(name string) (string, error) {
	data, err := os.ReadFile(os.Getenv(name))
	value := strings.TrimSpace(string(data))
	if err != nil || value == "" || strings.ContainsAny(value, "\n\r\x00") {
		return "", fmt.Errorf("%s must name a readable, non-empty, single-line secret file", name)
	}
	return value, nil
}
