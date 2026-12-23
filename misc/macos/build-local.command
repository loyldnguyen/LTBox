#!/bin/bash
# Double-click in Finder to run build-local.sh.
# Uses the x86_64 scrcpy slice from ~/Downloads when there is one.
cd "$(dirname "$0")/../.." || exit 1
export PATH="$HOME/.cargo/bin:$HOME/.homebrew/bin:/opt/homebrew/bin:$PATH"

tmp=""
finish() {
    status=$?
    [ -n "$tmp" ] && rm -rf "$tmp"
    echo
    if [ "$status" -eq 0 ]; then
        echo "=== BUILD XONG ==="
        open dist/macos
    else
        echo "=== BUILD LỖI (mã $status) - xem các dòng phía trên ==="
    fi
    read -r -p "Nhấn Enter để kết thúc..."
    exit "$status"
}
trap finish EXIT

if ! command -v wget >/dev/null 2>&1; then
    echo "Thiếu wget. Cài bằng: brew install wget"
    exit 1
fi

slice=""
for f in "$HOME/Downloads/scrcpy-macos-x86_64/scrcpy" "$HOME/Downloads/scrcpy"; do
    if [ -f "$f" ]; then slice="$f"; break; fi
done
zip="$HOME/Downloads/scrcpy-macos-x86_64.zip"
if [ -z "$slice" ] && [ -f "$zip" ]; then
    tmp="$(mktemp -d)"
    unzip -q "$zip" -d "$tmp" || exit 1
    slice="$tmp/scrcpy"
fi

if [ -n "$slice" ]; then
    echo "Dùng scrcpy x86_64: $slice"
    misc/macos/build-local.sh "$slice"
else
    echo "Không thấy scrcpy x86_64 trong Downloads: scrcpy chỉ chạy trên Apple Silicon."
    misc/macos/build-local.sh
fi
