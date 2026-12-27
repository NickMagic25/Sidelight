# syntax=docker/dockerfile:1
# From the repository root: docker compose build api
# Keep the compiler in sync with rust-toolchain.toml and tools/test-enrollment.sh.
FROM --platform=$BUILDPLATFORM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS rust-build
WORKDIR /src
ARG BUILDARCH
ARG TARGETARCH
# Keep rustc and build scripts native when targeting a different Linux CPU.
RUN set -eu; if [ "$BUILDARCH" != "$TARGETARCH" ]; then \
        case "$TARGETARCH" in amd64) cpu=x86_64 ;; arm64) cpu=aarch64 ;; *) exit 1 ;; esac; \
        rustup target add "$cpu-unknown-linux-gnu"; \
        apt-get update; \
        apt-get install -y --no-install-recommends "crossbuild-essential-$TARGETARCH"; \
        rm -rf /var/lib/apt/lists/*; \
        mkdir .cargo; \
        printf '[build]\ntarget = "%s-unknown-linux-gnu"\n[target.%s-unknown-linux-gnu]\nlinker = "%s-linux-gnu-gcc"\n' \
            "$cpu" "$cpu" "$cpu" > .cargo/config.toml; \
        ln -s "/src/target/$cpu-unknown-linux-gnu/release" /release; \
    else ln -s /src/target/release /release; fi
COPY Cargo.toml Cargo.lock THIRD_PARTY_LICENSES.txt ./
COPY 3rdparty/ 3rdparty/
COPY crates/ crates/
COPY locales/ locales/
COPY package/windows/resources.rs package/windows/
# Workspace resolution needs a target for the unbuilt desktop member.
COPY apps/sidelight/Cargo.toml apps/sidelight/
RUN mkdir -p apps/sidelight/src && touch apps/sidelight/src/main.rs
COPY apps/sidelight-cli/ apps/sidelight-cli/
COPY apps/sidelight-enroll/ apps/sidelight-enroll/
COPY apps/sidelight-server/ apps/sidelight-server/

# Cargo unpack markers must not be written concurrently by separate build containers.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=sidelight-worker-${TARGETARCH},target=/src/target,sharing=locked \
    cargo build --release --locked -p sidelight-server -p sidelight-enroll -p sidelight-cli && \
    install -D -t /out /release/sidelight-server /release/sidelight-enroll /release/sidelight-cli
RUN mkdir -m 0700 -p /mounts/data /mounts/state /mounts/state/config /mounts/state/config/Sidelight \
    /mounts/state/devices /mounts/state/enrollment /mounts/state/enrollment/apps /mounts/state/tmp

# Only the existing tsnet network helper uses Go.
FROM --platform=$BUILDPLATFORM golang:1.27.5-alpine@sha256:8a75a689dd0c842764e6df05ff6d8a06fd2c2824f3668352f747bef28e6b39fa AS tailnet
ARG TARGETOS
ARG TARGETARCH
ENV GOTOOLCHAIN=local CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH
WORKDIR /src

COPY tools/sidelight-tailnet/go.mod tools/sidelight-tailnet/go.sum ./
RUN go mod download && go mod verify
COPY tools/sidelight-tailnet/ ./
# Use the same feature exclusions as the desktop helper.
RUN --mount=type=cache,target=/root/.cache/go-build \
    go build -mod=readonly -trimpath -tags "$(sed -n 's/^TAGS=//p' build.sh)" \
    -ldflags="-s -w" -o /out/sidelight-tailnet .

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# Copy the parent so /data and /state keep their 0700 modes on new volumes.
COPY --from=rust-build --chown=65532:65532 /mounts/ /
COPY --from=rust-build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
# sidelight-enroll resolves sidelight-tailnet beside its own executable.
COPY --from=rust-build /out/ /usr/local/bin/
COPY --from=tailnet /out/ /usr/local/bin/
COPY THIRD_PARTY_LICENSES.txt /usr/share/doc/sidelight/
LABEL org.opencontainers.image.source="https://github.com/second-light/sidelight" \
    org.opencontainers.image.licenses="GPL-3.0-only"
# Large temporary files need disk-backed space with a read-only root.
ENV HOME=/state XDG_CONFIG_HOME=/state/config TMPDIR=/state/tmp \
    SIDELIGHT_ENROLL_SOCKET_PATH=/state/enroll.sock
USER 65532:65532
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 CMD ["/usr/local/bin/sidelight-server", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/sidelight-server"]
