#!/bin/sh
# Runs inside the Alpine folder of build.sh: builds Mesa and the test programs and collects /dist.
set -e
MESA=$1
jobs=$2
SDL=$3
weston=/src/weston-$4
export PATH=/usr/lib/llvm23/bin:/usr/sbin:/usr/bin:/sbin:/bin
src=/src/mesa-$MESA
build=/src/build-$MESA
# a tree configured without a window system is configured again
[ -f "$build/.wayland" ] || rm -rf "$build"
[ -f "$build/build.ninja" ] || meson setup "$build" "$src" --prefix=/usr --libdir=lib --buildtype=release \
    --wrap-mode=nodownload \
    -Dplatforms=wayland -Dgallium-drivers=llvmpipe,virgl -Dvulkan-drivers=swrast,virtio -Dllvm=enabled \
    -Dshared-llvm=disabled -Dopengl=true -Degl=enabled -Dgles1=disabled -Dgles2=enabled -Dgbm=enabled -Dglx=disabled \
    -Dglvnd=disabled -Dvideo-codecs= -Dvalgrind=disabled -Dlibunwind=disabled -Dlmsensors=disabled \
    -Dxmlconfig=disabled -Dexpat=disabled -Dzstd=enabled -Dbuild-tests=false
touch "$build/.wayland"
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

# SDL3 and its test programs, against this Mesa.
sdl=/src/SDL3-$SDL
cmake -S "$sdl" -B "$sdl/build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_PREFIX_PATH=/dist/usr \
    -DCMAKE_C_FLAGS=-I/dist/usr/include -DSDL_TESTS=ON -DSDL_X11=OFF -DSDL_WAYLAND=ON -DSDL_WAYLAND_LIBDECOR=OFF \
    -DSDL_KMSDRM=OFF -DSDL_PIPEWIRE=OFF -DSDL_PULSEAUDIO=OFF -DSDL_ALSA=OFF -DSDL_DBUS=OFF -DSDL_IBUS=OFF \
    -DSDL_LIBUDEV=OFF -DSDL_UNIX_CONSOLE_BUILD=OFF >"$sdl.log" || { tail -40 "$sdl.log"; exit 1; }
ninja -C "$sdl/build" -j "$jobs" >>"$sdl.log" || { tail -40 "$sdl.log"; exit 1; }
cp -L "$sdl"/build/libSDL3.so.0 /dist/usr/lib/
for t in testpopup testgles2 testvulkan testdropfile testcustomcursor; do
    install -D -m 755 "$sdl/build/test/$t" "/dist/bin/$t"
done

# Weston's EGL client and its subsurfaces demo (toy toolkit with cairo).
mkdir -p /src/gen
cd /src/gen
scan() { # protocol file, name
    wayland-scanner client-header "$1" "$2-client-protocol.h"
    wayland-scanner private-code "$1" "$2-protocol.c"
}
p=/usr/share/wayland-protocols
scan $p/stable/xdg-shell/xdg-shell.xml xdg-shell
scan $p/stable/viewporter/viewporter.xml viewporter
scan $p/stable/tablet/tablet-v2.xml tablet-unstable-v2
scan $p/staging/fractional-scale/fractional-scale-v1.xml fractional-scale-v1
scan $p/staging/tearing-control/tearing-control-v1.xml tearing-control-v1
scan $p/unstable/relative-pointer/relative-pointer-unstable-v1.xml relative-pointer-unstable-v1
scan $p/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml pointer-constraints-unstable-v1
scan $weston/protocol/color-management-v1.xml color-management-v1
scan $weston/protocol/text-cursor-position.xml text-cursor-position
scan $weston/protocol/ivi-application.xml ivi-application
printf '#define HAVE_MEMFD_CREATE 1\n#define HAVE_POSIX_FALLOCATE 1\n#define HAVE_XKBCOMMON_COMPOSE 1\n#define ENABLE_EGL 1\n' >config.h
printf '#define DATADIR "/usr/share"\n#define PACKAGE_STRING "weston"\n' >>config.h
inc="-I. -I$weston -I$weston/include -I$weston/clients -I/dist/usr/include"
gl="-L/dist/usr/lib -Wl,-rpath-link,/dist/usr/lib -lwayland-egl -lEGL -lGLESv2"
gcc -O2 -D_GNU_SOURCE $inc -o /dist/bin/weston-simple-egl $weston/clients/simple-egl.c $weston/shared/matrix.c \
    xdg-shell-protocol.c viewporter-protocol.c fractional-scale-v1-protocol.c tearing-control-v1-protocol.c \
    ivi-application-protocol.c $gl -lwayland-cursor -lwayland-client -lm
s=$weston/shared
gcc -O2 -D_GNU_SOURCE $inc -Wl,--allow-multiple-definition -o /dist/bin/weston-subsurfaces \
    $weston/clients/subsurfaces.c $weston/clients/window.c $s/os-compatibility.c $s/cairo-util.c $s/frame.c \
    $s/image-loader.c $s/file-util.c $s/hash.c $s/config-parser.c $s/option-parser.c $s/matrix.c \
    color-management-v1-protocol.c text-cursor-position-protocol.c relative-pointer-unstable-v1-protocol.c \
    pointer-constraints-unstable-v1-protocol.c tablet-unstable-v2-protocol.c viewporter-protocol.c \
    ivi-application-protocol.c xdg-shell-protocol.c $(pkg-config --cflags --libs cairo libpng xkbcommon pixman-1) \
    $gl -lwayland-cursor -lwayland-client -lm -lrt -lutil
mkdir -p /dist/usr/share/weston
cp $weston/data/*.png /dist/usr/share/weston/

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
