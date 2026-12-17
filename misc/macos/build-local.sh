#!/usr/bin/env bash
# Build the universal LTBox.app (and bundled scrcpy) on a local Apple Silicon Mac,
# doing what the CI "Build macos_universal" job does when no macos-26 runner is free.
#
#   misc/macos/build-local.sh [path/to/scrcpy-x86_64]
#
# LTBox itself is always universal: Rust cross-builds the x86_64 slice.
# scrcpy cannot be cross-built here (its deps scripts only build for the host),
# so its x86_64 slice comes from the CI "Build scrcpy (macos_x86_64)" job
# (artifact "scrcpy-macos-x86_64", built on an Intel runner) or from an Intel Mac.
# Without that slice the app still runs on Intel Macs, but the scrcpy button
# only works on Apple Silicon.
#
# Output (in dist/macos/):
#   LTBox.app
#   LTBox-macos_universal-v<version>.tar.gz + .sha256  <- upload both to the
#   GitHub Release draft; self-update and the Homebrew cask look for these names.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
cd "$REPO"

SCRCPY_VERSION="${SCRCPY_VERSION:-v5.1}"
X86_SLICE="${1:-}"
# Same floor as Info.plist's LSMinimumSystemVersion and the CI scrcpy jobs.
export MACOSX_DEPLOYMENT_TARGET=11.0

[ "$(uname -s)" = Darwin ] || { echo "Run this on macOS." >&2; exit 1; }
[ "$(uname -m)" = arm64 ] || { echo "This script expects an Apple Silicon Mac." >&2; exit 1; }

missing=()
for tool in cargo rustup meson ninja cmake nasm pkg-config autoconf automake glibtoolize curl lipo; do
    command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
if [ "${#missing[@]}" -gt 0 ]; then
    echo "Missing tools: ${missing[*]}" >&2
    echo "Install with: brew install meson ninja cmake nasm pkg-config autoconf automake libtool" >&2
    exit 1
fi

if [ -n "$X86_SLICE" ]; then
    [ -f "$X86_SLICE" ] || { echo "No such file: $X86_SLICE" >&2; exit 1; }
    archs="$(lipo -archs "$X86_SLICE")"
    [ "$archs" = x86_64 ] || { echo "$X86_SLICE is '$archs', expected x86_64" >&2; exit 1; }
fi

echo "==> Building scrcpy (arm64)"
VERSION="$SCRCPY_VERSION" vendor/scrcpy/release/build_macos.sh aarch64
dist="$REPO/vendor/scrcpy/release/work/build-macos-aarch64/dist"

install_dir="$REPO/vendor/scrcpy/app/deps/work/install"
mkdir -p "$install_dir"
if [ ! -f "$install_dir/scrcpy-server" ]; then
    curl -fsSL -o "$install_dir/scrcpy-server" \
        "https://github.com/Genymobile/scrcpy/releases/download/${SCRCPY_VERSION}/scrcpy-server-${SCRCPY_VERSION}"
fi
cp "$install_dir/scrcpy-server" "$dist/scrcpy-server"

if [ -n "$X86_SLICE" ]; then
    echo "==> Merging scrcpy arm64 + x86_64"
    lipo -create "$dist/scrcpy" "$X86_SLICE" -output "$dist/scrcpy.universal"
    mv "$dist/scrcpy.universal" "$dist/scrcpy"
    chmod +x "$dist/scrcpy"
else
    echo "WARNING: no x86_64 scrcpy slice given; bundled scrcpy will be arm64 only." >&2
fi

echo "==> Building LTBox.app (universal)"
SCRCPY_DIST_DIR="$dist" "$HERE/make-app.sh"

app="$REPO/dist/macos/LTBox.app"
echo
echo "Architectures in the bundle:"
for bin in "$app/Contents/MacOS/ltbox" "$app/Contents/Resources/scrcpy/scrcpy" "$app/Contents/Resources/scrcpy/adb"; do
    printf '  %-12s %s\n' "$(basename "$bin")" "$(lipo -archs "$bin")"
done

# Name the archive the way the release, self-update and Homebrew expect, with a
# GNU-style sidecar (`<sha256>  <file>`), as the CI job used to.
version="$(sed -n -E 's/^version = "([^"]+)".*/\1/p' Cargo.toml | head -1)"
release_name="LTBox-macos_universal-v${version}.tar.gz"
(
    cd "$REPO/dist/macos"
    cp LTBox-macos-universal.tar.gz "$release_name"
    shasum -a 256 "$release_name" | awk '{print $1"  "$2}' > "$release_name.sha256"
)
echo
echo "Upload to the v${version} release:"
echo "  $REPO/dist/macos/$release_name"
echo "  $REPO/dist/macos/$release_name.sha256"
if [ "$(lipo -archs "$app/Contents/Resources/scrcpy/scrcpy")" != "x86_64 arm64" ]; then
    echo "WARNING: scrcpy is not universal; Intel Macs will not be able to use it." >&2
fi
