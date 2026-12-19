#!/bin/sh
# Builds sidelight-tailnet into build/ for one target: mac (Apple silicon), mac-universal (Apple silicon and Intel
# in one file), linux (x86_64), linux-arm64, windows (x86_64), windows-x86 (32-bit), windows-arm64, or all (mac and
# windows, the default).
# Go: $GO, else `go` on the PATH.
set -o errexit -o nounset
CDPATH= cd -- "$(dirname -- "$0")"
GO=${GO:-$(command -v go || echo go)}
if ! "$GO" version >/dev/null 2>&1; then
  echo "build.sh: no Go at $GO (set GO, or put go on the PATH)" >&2
  exit 1
fi
export GOTOOLCHAIN=local CGO_ENABLED=0
# Left out of Tailscale: log upload, network flow logs, device posture (serial numbers), the
# list of listening ports, self-update, the peer API (an open port on every network), and features
# Sidelight never uses. The release workflow reads this line too.
TAGS=ts_omit_logtail,ts_omit_netlog,ts_omit_posture,ts_omit_portlist,ts_omit_clientupdate,ts_omit_ssh,ts_omit_taildrop,ts_omit_webclient,ts_omit_drive,ts_omit_capture,ts_omit_tpm,ts_omit_peerapiserver
mkdir -p build
# Go won't write over a two-architecture file lipo made, so the old output goes first.
build() {
  rm -f -- "$3"
  GOOS=$1 GOARCH=$2 "$GO" build -trimpath -tags "$TAGS" -ldflags "-s -w" -o "$3" .
}
case ${1:-all} in
  mac) build darwin arm64 build/sidelight-tailnet ;;
  mac-universal)
    build darwin arm64 build/sidelight-tailnet-arm64
    build darwin amd64 build/sidelight-tailnet-x86_64
    lipo -create -output build/sidelight-tailnet build/sidelight-tailnet-arm64 build/sidelight-tailnet-x86_64 ;;
  linux | linux-arm64)
    if [ "$1" = linux ]; then arch=amd64; else arch=arm64; fi
    build linux "$arch" build/sidelight-tailnet ;;
  windows) build windows amd64 build/sidelight-tailnet.exe ;;
  windows-x86) build windows 386 build/sidelight-tailnet.exe ;;
  windows-arm64) build windows arm64 build/sidelight-tailnet.exe ;;
  all) build darwin arm64 build/sidelight-tailnet; build windows amd64 build/sidelight-tailnet.exe ;;
  *)
    echo "usage: build.sh [mac | mac-universal | linux | linux-arm64 | windows | windows-x86 | windows-arm64 | all]" >&2
    exit 2 ;;
esac
