#!/bin/sh
# Build the iOS device enrollment helper and exercise only its offline path on Linux.
set -eu
CDPATH= cd -- "$(dirname -- "$0")/.."
version=$(sed -n 's/^channel = "\([^"]*\)"/\1/p' rust-toolchain.toml)
image="rust:$version-bookworm"
out=$(mktemp -d "${TMPDIR:-/tmp}/sidelight-trial.XXXXXXXX")
cleanup() {
    rm -f -- "$out/sidelight-enroll"
    rmdir -- "$out"
}
trap cleanup EXIT

# Build in a disposable target directory. No Docker socket, Apple or Tailscale
# state is mounted. Only the trial executable leaves the build container.
docker run --rm --workdir /src \
    --mount "type=bind,source=$PWD/Cargo.toml,target=/src/Cargo.toml,readonly" \
    --mount "type=bind,source=$PWD/Cargo.lock,target=/src/Cargo.lock,readonly" \
    --mount "type=bind,source=$PWD/apps,target=/src/apps,readonly" \
    --mount "type=bind,source=$PWD/crates,target=/src/crates,readonly" \
    --mount "type=bind,source=$PWD/3rdparty,target=/src/3rdparty,readonly" \
    --mount "type=bind,source=$PWD/.github/images,target=/src/.github/images,readonly" \
    --mount "type=bind,source=$out,target=/out" \
    -e CARGO_TARGET_DIR=/tmp/target -e CARGO_PROFILE_DEV_DEBUG=0 -e SIDELIGHT_TEST_SWITCHES=1 \
    "$image" sh -ec '
        cargo test --locked -p sidelight_utils --lib enrollment::tests
        cargo test --locked -p sidelight-enroll
        cargo build --locked -p sidelight-enroll
        install -m 0755 /tmp/target/debug/sidelight-enroll /out/sidelight-enroll
    '

# No source, network, host state or device service in the rehearsal.
docker run --rm --network none --read-only --cap-drop ALL --user 65534:65534 \
    --security-opt no-new-privileges --tmpfs /tmp:mode=1777,size=4m \
    --mount "type=bind,source=$out/sidelight-enroll,target=/trial,readonly" \
    "$image" /trial simulate
