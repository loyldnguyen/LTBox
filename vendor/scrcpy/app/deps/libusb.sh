#!/usr/bin/env bash
set -ex
. $(dirname ${BASH_SOURCE[0]})/_init
process_args "$@"

VERSION=1.0.30
# Release tarball, not the tag archive: it ships a generated `configure`, so no
# autoconf/automake/libtool is needed (Homebrew no longer has bottles for them on
# Intel macOS, and building automake from ftp.gnu.org kept timing out in CI).
URL="https://github.com/libusb/libusb/releases/download/v$VERSION/libusb-$VERSION.tar.bz2"
SHA256SUM=fea36f34f9156400209595e300840767ab1a385ede1dc7ee893015aea9c6dbaf

PROJECT_DIR="libusb-$VERSION"
FILENAME="$PROJECT_DIR.tar.bz2"

cd "$SOURCES_DIR"

if [[ -x "$PROJECT_DIR/configure" ]]
then
    echo "$PWD/$PROJECT_DIR" found
else
    # An older checkout from the tag archive has no configure; replace it.
    rm -rf "$PROJECT_DIR"
    get_file "$URL" "$FILENAME" "$SHA256SUM"
    tar xf "$FILENAME"  # First level directory is "$PROJECT_DIR"
fi

mkdir -p "$BUILD_DIR/$PROJECT_DIR"
cd "$BUILD_DIR/$PROJECT_DIR"

export CFLAGS='-O2'
export CXXFLAGS="$CFLAGS"

if [[ -d "$DIRNAME" ]]
then
    echo "'$PWD/$DIRNAME' already exists, not reconfigured"
    cd "$DIRNAME"
else
    mkdir "$DIRNAME"
    cd "$DIRNAME"

    conf=(
        --prefix="$INSTALL_DIR/$DIRNAME"
    )

    if [[ "$LINK_TYPE" == static ]]
    then
        conf+=(
            --enable-static
            --disable-shared
        )
    else
        conf+=(
            --disable-static
            --enable-shared
        )
    fi

    if [[ "$BUILD_TYPE" == cross ]]
    then
        conf+=(
            --host="$HOST_TRIPLET"
        )
    fi

    "$SOURCES_DIR/$PROJECT_DIR"/configure "${conf[@]}"
fi

make -j"$NPROC"
make install-strip
