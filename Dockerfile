# syntax=docker/dockerfile:1.7
#
# Reproducible Linux build of LTBox (same Ubuntu 24.04 ABI baseline as CI).
#
#   # Binary only -> ./out/ltbox
#   docker buildx build --target export-ltbox --output type=local,dest=out .
#
#   # Binary + custom scrcpy bundle -> ./out/LTBox-linux_x86_64/
#   docker buildx build --target export-bundle --output type=local,dest=out .
#
# Only linux x86_64 is shipped, so every stage is pinned to linux/amd64. On an
# Apple Silicon Mac this runs under emulation and is slower; that is expected.
#
# The container only builds. A USB device cannot be passed through to Docker
# Desktop on macOS/Windows, so run the resulting binary on a real Linux host.

ARG UBUNTU_VERSION=24.04
ARG SCRCPY_VERSION=v5.1

########################################################################
# Base: native deps + the toolchain pinned by rust-toolchain.toml
########################################################################
FROM --platform=linux/amd64 ubuntu:${UBUNTU_VERSION} AS rust-base
ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH

# Keep in sync with "Install native deps" in .github/workflows/rust-ci.yml.
RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt,sharing=locked \
    rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get -o Acquire::Retries=5 update \
 && apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
      ca-certificates curl git build-essential clang pkg-config python3 \
      libusb-1.0-0-dev libudev-dev \
      libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
      libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
      libfontconfig1-dev

WORKDIR /src
# Install exactly the pinned toolchain in its own layer so it is cached
# independently of source changes.
COPY rust-toolchain.toml ./
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none \
 && rustup toolchain install \
 && rustc --version

########################################################################
# Build LTBox
########################################################################
FROM rust-base AS build-ltbox
COPY . .
# Cache mounts keep the registry, git deps (avbtool-rs, magiskboot, kptools)
# and target/ between builds; copy the binary out before the mount goes away.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target,id=ltbox-target-amd64 \
    cargo build --release --locked -p ltbox-gui \
 && install -D -m 0755 target/release/ltbox /out/ltbox

# Optional: run the same checks as CI inside the container.
#   docker buildx build --target test .
FROM build-ltbox AS test
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target,id=ltbox-target-amd64 \
    rustup component add rustfmt clippy \
 && cargo fmt --all -- --check \
 && cargo clippy --workspace --all-targets --locked -- -D warnings \
 && cargo test --workspace --locked

########################################################################
# Build the vendored custom scrcpy (mirrors the CI "Build custom scrcpy" step)
########################################################################
FROM --platform=linux/amd64 ubuntu:${UBUNTU_VERSION} AS build-scrcpy
ARG SCRCPY_VERSION
ENV DEBIAN_FRONTEND=noninteractive
RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt,sharing=locked \
    rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get -o Acquire::Retries=5 update \
 && pkgs="ca-certificates curl wget git file build-essential pkg-config python3 \
      meson ninja-build cmake autoconf automake libtool unzip \
      libv4l-dev libasound2-dev libpulse-dev libaudio-dev libfribidi-dev \
      libjack-dev libsndio-dev libx11-dev libxext-dev libxrandr-dev \
      libxcursor-dev libxfixes-dev libxi-dev libxss-dev libxtst-dev \
      libdrm-dev libva-dev libgbm-dev libgl1-mesa-dev libgles2-mesa-dev \
      libegl1-mesa-dev libdbus-1-dev libibus-1.0-dev libthai-dev \
      libpipewire-0.3-dev libdecor-0-dev liburing-dev nasm" \
 && apt-get -o Acquire::Retries=5 install -y --no-install-recommends $pkgs

WORKDIR /src
COPY vendor/scrcpy ./vendor/scrcpy
RUN --mount=type=cache,target=/src/vendor/scrcpy/app/deps/work,id=scrcpy-deps-amd64 \
    set -eux; \
    arch=x86_64; \
    install_dir=vendor/scrcpy/app/deps/work/install; \
    VERSION=${SCRCPY_VERSION} vendor/scrcpy/release/build_linux.sh "$arch"; \
    dist="vendor/scrcpy/release/work/build-linux-$arch/dist"; \
    [ -f "$install_dir/scrcpy-server" ] || curl -fsSL -o "$install_dir/scrcpy-server" \
      "https://github.com/Genymobile/scrcpy/releases/download/${SCRCPY_VERSION}/scrcpy-server-${SCRCPY_VERSION}"; \
    cp "$install_dir/scrcpy-server" "$dist/scrcpy-server"; \
    file "$dist/scrcpy"; \
    mkdir -p /out/scrcpy && cp -r "$dist/." /out/scrcpy/

########################################################################
# Export stages (use with --output type=local,dest=out)
########################################################################
FROM scratch AS export-ltbox
COPY --from=build-ltbox /out/ltbox /ltbox

FROM scratch AS export-bundle
COPY --from=build-ltbox /out/ltbox /LTBox-linux_x86_64/ltbox
COPY --from=build-scrcpy /out/scrcpy /LTBox-linux_x86_64/scrcpy
COPY README.md LICENSE /LTBox-linux_x86_64/
