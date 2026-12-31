#!/bin/sh
# Runs inside the Alpine folder of build.sh: builds Mesa and the test programs and collects /dist.
set -e
MESA=$1
jobs=$2
export PATH=/usr/lib/llvm23/bin:/usr/sbin:/usr/bin:/sbin:/bin
src=/src/mesa-$MESA
build=/src/build-$MESA
[ -f "$build/build.ninja" ] || meson setup "$build" "$src" --prefix=/usr --libdir=lib --buildtype=release \
    --wrap-mode=nodownload \
    -Dplatforms= -Dgallium-drivers=llvmpipe,virgl -Dvulkan-drivers=swrast,virtio -Dllvm=enabled \
    -Dshared-llvm=disabled -Dopengl=true -Degl=enabled -Dgles1=disabled -Dgles2=enabled -Dgbm=enabled -Dglx=disabled \
    -Dglvnd=disabled -Dvideo-codecs= -Dvalgrind=disabled -Dlibunwind=disabled -Dlmsensors=disabled \
    -Dxmlconfig=disabled -Dexpat=disabled -Dzstd=enabled -Dbuild-tests=false
ninja -C "$build" -j "$jobs"
rm -rf /dist
DESTDIR=/dist meson install -C "$build" --no-rebuild >/dev/null

# Test programs.
cd /src/test
glslangValidator -V --vn compute_spirv -o compute_spv.h compute.comp >/dev/null
gcc -O2 -Wall -Wextra -o vkcompute vkcompute.c -lvulkan
gcc -O2 -Wall -Wextra -I/dist/usr/include -o eglrender eglrender.c -L/dist/usr/lib -Wl,-rpath-link,/dist/usr/lib -lEGL -lGLESv2 -lgbm
install -D -m 755 vkcompute /dist/bin/vkcompute
install -D -m 755 eglrender /dist/bin/eglrender

# Everything the programs and drivers need besides Mesa, found through their DT_NEEDED entries.
install -D -m 755 /lib/ld-musl-x86_64.so.1 /dist/lib/ld-musl-x86_64.so.1
cp -L /usr/lib/libvulkan.so.1 /dist/usr/lib/
rm -rf /dist/usr/include /dist/usr/lib/pkgconfig
while :; do
    new=0
    for f in $(find /dist -type f); do
        for name in $(readelf -d "$f" 2>/dev/null | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'); do
            [ "$name" = libc.musl-x86_64.so.1 ] && continue
            [ -e "/dist/usr/lib/$name" ] && continue
            found=$(ls "/usr/lib/$name" "/lib/$name" 2>/dev/null | head -1)
            [ -n "$found" ] || { echo "missing library $name of $f"; exit 1; }
            cp -L "$found" "/dist/usr/lib/$name"
            new=1
        done
    done
    [ $new = 1 ] || break
done
cp /dist/lib/ld-musl-x86_64.so.1 /dist/lib/libc.musl-x86_64.so.1
find /dist -type f \( -name '*.so*' -o -path '*/bin/*' \) -exec strip --strip-unneeded {} + 2>/dev/null || true
du -sh /dist
find /dist -type f -o -type l | sort
cat /dist/usr/share/vulkan/icd.d/*.json
