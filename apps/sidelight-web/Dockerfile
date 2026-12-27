# syntax=docker/dockerfile:1
FROM caddy:2.11.9-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0
COPY Caddyfile /etc/caddy/Caddyfile
COPY public/ /srv/
COPY --from=root LICENSE /usr/share/doc/sidelight/
COPY THIRD_PARTY_LICENSES.txt /usr/share/doc/sidelight/
# Caddy's own image sets all of these to Caddy's.
LABEL org.opencontainers.image.title="sidelight-web" \
    org.opencontainers.image.description="The web page of Sidelight's home server, served by Caddy" \
    org.opencontainers.image.url="https://github.com/second-light/sidelight" \
    org.opencontainers.image.source="https://github.com/second-light/sidelight" \
    org.opencontainers.image.documentation="https://github.com/second-light/sidelight/blob/main/docs/server-worker.md" \
    org.opencontainers.image.vendor="Second Light" \
    org.opencontainers.image.licenses="GPL-3.0-only" \
    org.opencontainers.image.version=""
ENV XDG_DATA_HOME=/tmp
USER 65532:65532
EXPOSE 8080
# Check readiness through the same proxy clients use, without an owner token.
HEALTHCHECK --interval=15s --timeout=3s --start-period=3s --retries=3 CMD \
    host="${SIDELIGHT_WEB_BIND:-127.0.0.1}"; \
    case "$host" in *:*) host="[$host]" ;; esac; \
    wget -q -O /dev/null "http://$host:${SIDELIGHT_WEB_PORT:-8080}/healthz"
CMD ["caddy", "run", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile"]
