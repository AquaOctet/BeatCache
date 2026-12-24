# Toolchain for scripts/linux.sh: Rust, Node, pnpm, cargo-deny and the Tauri 2
# prerequisites. Sources are mounted, never copied in.
#
# Ubuntu 24.04 on purpose: a bundle needs at least the glibc it was built with,
# so the oldest workable release reaches the most distributions, and anything
# older lacks the libstdc++ (GCC 14) the prebuilt ONNX Runtime links against.
FROM rust:1.88-bookworm AS rust

FROM ubuntu:24.04
COPY --from=rust /usr/local/cargo /usr/local/cargo
COPY --from=rust /usr/local/rustup /usr/local/rustup
ENV CARGO_HOME=/usr/local/cargo RUSTUP_HOME=/usr/local/rustup \
    PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends \
      libwebkit2gtk-4.1-dev build-essential g++-14 pkg-config curl wget file libxdo-dev libssl-dev libclang-dev \
      libayatana-appindicator3-dev librsvg2-dev libasound2-dev ca-certificates \
      rsync xdg-utils \
 && update-alternatives --install /usr/bin/cc cc /usr/bin/gcc-14 100 \
 && update-alternatives --install /usr/bin/c++ c++ /usr/bin/g++-14 100 \
 && curl -fsSL https://deb.nodesource.com/setup_22.x | bash - \
 && apt-get install -y -qq nodejs \
 && npm install -g pnpm@10.15.1 \
 && rustup component add clippy rustfmt \
 && cargo install cargo-deny --locked --version 0.20.2 \
 && rm -rf /var/lib/apt/lists/* "$CARGO_HOME/registry"
