# syntax=docker/dockerfile:1
#
# Container images, distroless and non-root:
#   relay: the Hearth relay (QUIC/WebTransport on UDP 7443, TLS/TCP fallback
#          on TCP 7443), with OpenTelemetry export
#   web:   the browser build behind `hearth-web serve` (HTTP 8080; put TLS
#          in front). Build the site first: scripts/build-web.sh
#
#   docker buildx build --target relay -t hearth-relay .
#   docker buildx build --target web -t hearth-web .
#   docker buildx build --platform linux/amd64,linux/arm64 --target relay ...
#
# Binaries are cross-compiled on the build machine's own architecture (no
# emulation). x86-64 builds assume x86-64-v3 (AVX2, 2015+ CPUs, see
# .cargo/config.toml); for older CPUs: --build-arg RUSTFLAGS="-C target-cpu=x86-64-v2".
#
# To package binaries built elsewhere (the release workflow, local tests),
# put hearth-server and hearth-web in dist/linux-<amd64|arm64>/ and pass
# --build-arg BINARIES=prebuilt: nothing is compiled then.

ARG RUST_VERSION=1.100.1
ARG DEBIAN=trixie
# What that tag of the Rust image was when it was chosen. It moves with the
# two above, by hand:
#   docker buildx imagetools inspect docker.io/library/rust:<version>-slim-<debian>
ARG RUST_IMAGE=sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
ARG BINARIES=build

FROM --platform=$BUILDPLATFORM docker.io/library/rust:${RUST_VERSION}-slim-${DEBIAN}@${RUST_IMAGE} AS build
ARG TARGETARCH
ARG RUSTFLAGS
# the image's toolchain, not rust-toolchain.toml's extras (wasm, clippy)
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION} CARGO_TERM_COLOR=always
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang pkg-config \
    && if [ "$TARGETARCH" = arm64 ] && [ "$(dpkg --print-architecture)" != arm64 ]; then \
         apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross; fi \
    && if [ "$TARGETARCH" = amd64 ] && [ "$(dpkg --print-architecture)" != amd64 ]; then \
         apt-get install -y --no-install-recommends gcc-x86-64-linux-gnu libc6-dev-amd64-cross; fi \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=hearth-target-${TARGETARCH},sharing=locked \
    set -eu; \
    [ -n "${RUSTFLAGS:-}" ] || unset RUSTFLAGS; \
    case "$TARGETARCH" in \
      amd64) T=x86_64-unknown-linux-gnu; \
             export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc ;; \
      arm64) T=aarch64-unknown-linux-gnu; \
             export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc ;; \
      *) echo "unsupported architecture $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    command -v "${T%%-unknown*}-linux-gnu-gcc" >/dev/null || unset CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER CC_x86_64_unknown_linux_gnu CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER CC_aarch64_unknown_linux_gnu; \
    rustup target add "$T"; \
    cargo build --release --locked --target "$T" -p hearth-server -p hearth-web --features hearth-server/otel; \
    mkdir -p /out /out/data; \
    cp "target/$T/release/hearth-server" "target/$T/release/hearth-web" /out/

FROM scratch AS prebuilt
ARG TARGETARCH
COPY dist/linux-${TARGETARCH}/hearth-server dist/linux-${TARGETARCH}/hearth-web /out/
WORKDIR /out/data

FROM ${BINARIES} AS binaries

# the browser build, checked: an image without it would serve a blank page
FROM --platform=$BUILDPLATFORM docker.io/library/rust:${RUST_VERSION}-slim-${DEBIAN}@${RUST_IMAGE} AS site
COPY web/ /site/
RUN test -f /site/pkg/hearth_app_bg.wasm && test -f /site/boot.js \
    || { echo "the browser build is missing: run scripts/build-web.sh first" >&2; exit 1; }

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS relay
LABEL org.opencontainers.image.title="Hearth relay" \
      org.opencontainers.image.description="Untrusted, account-less relay for Hearth's end-to-end encrypted chat and calls" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/mgl/hearth"
COPY --from=binaries /out/hearth-server /usr/local/bin/hearth-server
# TLS identity and offline queues; mount a volume to keep them
COPY --from=binaries --chown=nonroot:nonroot /out/data /data
ENV HEARTH_LISTEN=0.0.0.0:7443 HEARTH_DATA=/data HEARTH_LOG_FORMAT=json
EXPOSE 7443/udp 7443/tcp
USER nonroot
ENTRYPOINT ["/usr/local/bin/hearth-server"]

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS web
LABEL org.opencontainers.image.title="Hearth web client" \
      org.opencontainers.image.description="Hearth's browser build (WebAssembly), precompressed, with a strict CSP" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/mgl/hearth"
COPY --from=binaries /out/hearth-web /usr/local/bin/hearth-web
COPY --from=site /site /srv/hearth
ENV HEARTH_WEB_ROOT=/srv/hearth HEARTH_WEB_LISTEN=0.0.0.0:8080 HEARTH_LOG_FORMAT=json
EXPOSE 8080/tcp
USER nonroot
ENTRYPOINT ["/usr/local/bin/hearth-web", "serve"]
