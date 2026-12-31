# Shared by build.sh and buildid.sh (sourced): downloads and unpacks the Linux source, configures it for DerpOS and
# builds our own modules. Expects $1 = work directory, $2 = output directory; sets $work $out $source $jobs $here.
set -e
VERSION=6.18.67
SHA256=5101aecb9198c8153f6915b5f5186333b8e5f01b7f19ae465f39c14dc3a0a54c
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1" "$2"
work=$(cd "$1" && pwd)
out=$(cd "$2" && pwd)
tarball=$work/linux-$VERSION.tar.xz
source=$work/linux-$VERSION
[ -f "$tarball" ] || { wget -q -O "$tarball.part" "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$VERSION.tar.xz" && mv "$tarball.part" "$tarball"; }
echo "$SHA256  $tarball" | sha256sum -c - >/dev/null
[ -f "$source/.unpacked" ] || { rm -rf "$source"; tar -C "$work" -xf "$tarball"; touch "$source/.unpacked"; }
jobs=$(nproc)
cd "$source"
# A build of the whole kernel (nvidia.sh) leaves these: emul.ko would be told that vmlinux already exports its names.
rm -f Module.symvers vmlinux.symvers
make -s LLVM=1 tinyconfig
cat "$here/config" >>.config
make -s LLVM=1 olddefconfig
# A line olddefconfig dropped would change what the module expects from DerpOS.
grep '^CONFIG_' "$here/config" | while read -r line; do
    grep -qx "$line" .config || { echo "not in .config: $line"; exit 1; }
done
make -s LLVM=1 -j"$jobs" modules_prepare
# our own modules: copies, so that the sources stay free of build output
rm -rf "$work/emul" "$work/probe" "$work/gpu"
cp -r "$here/emul" "$here/probe" "$here/gpu" "$work/"
cp "$here/derp.h" "$work/"
for module in emul probe; do
    make -s LLVM=1 -j"$jobs" M="$work/$module" KBUILD_MODPOST_WARN=1 modules
done
