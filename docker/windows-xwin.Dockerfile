# Base image for scripts/prepare-windows-builder.sh. Two targets:
#   windows     cross-builds the Windows installer
#   linux-test  adds WebKitGTK and Xvfb, which `cargo test` needs to link Tauri on Linux
FROM node:22-bookworm-slim AS node

FROM rust:1.95-slim-bookworm AS windows
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && npm install -g pnpm@9 \
    && npm cache clean --force
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
      build-essential ca-certificates clang curl git lld llvm nsis pkg-config \
    && rm -rf /var/lib/apt/lists/*
ARG CARGO_XWIN_VERSION=0.25.0
ARG CARGO_XWIN_SHA256=0f09f9df77889309550cf868f38172b3adc103f6509078c1130c145fc3016a85
RUN curl -fsSL -o /tmp/cargo-xwin.tar.gz \
      "https://github.com/rust-cross/cargo-xwin/releases/download/v${CARGO_XWIN_VERSION}/cargo-xwin-v${CARGO_XWIN_VERSION}.x86_64-unknown-linux-musl.tar.gz" \
    && echo "${CARGO_XWIN_SHA256}  /tmp/cargo-xwin.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/cargo-xwin.tar.gz -C /usr/local/bin cargo-xwin \
    && rm /tmp/cargo-xwin.tar.gz \
    && rustup target add x86_64-pc-windows-msvc \
    && rustup component add rustfmt clippy
# Downloading the MSVC CRT and Windows SDK means accepting Microsoft's licence.
ENV XWIN_ACCEPT_LICENSE=1

FROM windows AS linux-test
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
      dbus-x11 libayatana-appindicator3-dev libssl-dev libwebkit2gtk-4.1-dev \
      librsvg2-dev procps xauth xdotool xvfb \
    && rm -rf /var/lib/apt/lists/*
