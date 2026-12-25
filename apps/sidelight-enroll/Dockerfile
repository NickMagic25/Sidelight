# syntax=docker/dockerfile:1
# From the repository root: docker build -f apps/sidelight-enroll/Dockerfile -t sidelight-worker:local .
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
COPY apps/sidelight/ apps/sidelight/
COPY apps/sidelight-cli/ apps/sidelight-cli/
COPY apps/sidelight-enroll/ apps/sidelight-enroll/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,id=sidelight-worker-${TARGETARCH},target=/src/target,sharing=locked \
    cargo build --release --locked -p sidelight-enroll -p sidelight-cli && \
    install -D -t /out /release/sidelight-enroll /release/sidelight-cli

FROM --platform=$BUILDPLATFORM golang:1.27.5-alpine@sha256:8a75a689dd0c842764e6df05ff6d8a06fd2c2824f3668352f747bef28e6b39fa AS go-build
ARG TARGETOS
ARG TARGETARCH
ENV GOTOOLCHAIN=local CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH
WORKDIR /src

FROM go-build AS tailnet
COPY tools/sidelight-tailnet/go.mod tools/sidelight-tailnet/go.sum ./
RUN go mod download && go mod verify
COPY tools/sidelight-tailnet/ ./
# Use the same feature exclusions as the desktop helper.
RUN --mount=type=cache,target=/root/.cache/go-build \
    go build -mod=readonly -trimpath -tags "$(sed -n 's/^TAGS=//p' build.sh)" \
    -ldflags="-s -w" -o /out/sidelight-tailnet .

FROM go-build AS worker
COPY apps/sidelight-api/go.mod apps/sidelight-api/go.sum ./
COPY apps/sidelight-api/internal/jobs/ internal/jobs/
COPY apps/sidelight-api/cmd/sidelight-worker/ cmd/sidelight-worker/
RUN --mount=type=cache,target=/root/.cache/go-build \
    go build -mod=readonly -trimpath -ldflags="-s -w" -o /out/sidelight-worker ./cmd/sidelight-worker && \
    mkdir /mounts && \
    mkdir -m 0700 /mounts/jobs /mounts/state /mounts/state/config /mounts/state/enrollment /mounts/state/tmp

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# Copy the parent so /jobs and /state keep their 0700 modes on new volumes.
COPY --from=worker --chown=65532:65532 /mounts/ /
COPY --from=rust-build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
# sidelight-enroll resolves sidelight-tailnet beside its own executable.
COPY --from=rust-build /out/ /usr/local/bin/
COPY --from=tailnet /out/ /usr/local/bin/
COPY --from=worker /out/ /usr/local/bin/
# Large temporary files need space on the worker's private volume with a read-only root.
ENV HOME=/state XDG_CONFIG_HOME=/state/config TMPDIR=/state/tmp
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/sidelight-worker"]
