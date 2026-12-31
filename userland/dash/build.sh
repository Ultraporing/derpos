#!/bin/sh
# Builds DerpOS's /bin/sh: dash (BSD-3-Clause; its generated signal names are GPL-2.0-or-later), static, from the
# release tarball pinned by its SHA-256. The kernel embeds the result (kernel/build.rs).
#   sh build.sh <work directory> <output directory>
# Needs a C compiler and make; musl (Alpine's gcc, or `musl-gcc` elsewhere) gives the smallest program. Run in the
# Linux VM by `derptool dash`, and on the CI runners directly.
set -e
VERSION=0.5.13.5
SHA256=40090101a2a491f13e901d3d48e90414f26634628b9bfff35ff540363c227a7d
mkdir -p "$1" "$2"
work=$(cd "$1" && pwd)
out=$(cd "$2" && pwd)
tarball=$work/dash-$VERSION.tar.gz
check() { echo "$SHA256  $tarball" | sha256sum -c - >/dev/null 2>&1; }
# upstream has no HTTPS; the hash decides what is accepted, whichever server answers
for url in "http://gondor.apana.org.au/~herbert/dash/files/dash-$VERSION.tar.gz" \
    "https://distfiles.alpinelinux.org/distfiles/edge/dash-$VERSION.tar.gz"; do
    check && break
    wget -q -O "$tarball" "$url" || true
done
check || { echo "error: cannot download dash-$VERSION.tar.gz with the pinned SHA-256"; exit 1; }
rm -rf "$work/dash-$VERSION"
tar -C "$work" -xzf "$tarball"
cd "$work/dash-$VERSION"
if command -v musl-gcc >/dev/null; then CC=musl-gcc; fi
# fixed address (not PIE), static: nothing else has to be on the volume
./configure CC="${CC:-cc}" CFLAGS="-Os -fno-pie" LDFLAGS="-static -no-pie -s" >configure.log
make -j"$(nproc)" >make.log
cp src/dash "$out/sh"
cp COPYING "$out/sh.licence"
"$out/sh" -c 'echo built dash'
