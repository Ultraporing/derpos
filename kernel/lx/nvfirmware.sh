#!/bin/sh
# NVIDIA's firmware for the open kernel modules (#328), taken out of NVIDIA's own driver package on the user's request
# (`derptool lxbuild nvidia-firmware`). Nothing of it is part of DerpOS; its licence comes with it and DerpOS shows it
# before the files are used (`firmware get nvidia <folder>`).   sh nvfirmware.sh <work directory> <output directory>
set -e
VERSION=620.85.02
SHA256=7e4d8a1e690ca3d4b9bd5650d19450b864ef970eb4d0a8b3a74dfcb84395e534
work=$(cd "$1" && pwd)
out=$(mkdir -p "$2" && cd "$2" && pwd)
run=$work/NVIDIA-Linux-x86_64-$VERSION.run
url=https://download.nvidia.com/XFree86/Linux-x86_64/$VERSION/NVIDIA-Linux-x86_64-$VERSION.run
if [ ! -f "$run" ]; then
    wget -q -O "$run.part" "$url" || { rm -f "$run.part"; echo "download failed: $url"; exit 1; }
    mv "$run.part" "$run"
fi
echo "$SHA256  $run" | sha256sum -c - >/dev/null || { rm -f "$run"; echo "wrong checksum of $url"; exit 1; }
rm -rf "$work/nvrun"
sh "$run" --extract-only --target "$work/nvrun" >/dev/null
mkdir -p "$out/nvidia/$VERSION"
cp "$work/nvrun/LICENSE" "$work"/nvrun/firmware/gsp_*.bin "$work"/nvrun/firmware/ucodes_*.bin "$out/nvidia/$VERSION/"
rm -rf "$work/nvrun"
(cd "$out" && sha256sum nvidia/$VERSION/*)
