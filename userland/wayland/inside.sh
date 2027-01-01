#!/bin/sh
# The part of build.sh that runs inside the build system of one architecture: sources in /src, programs to /dist.
set -e
jobs=$1
cd /src
export CFLAGS="-O2 -fno-pie" LDFLAGS="-static -no-pie" PKG_CONFIG="pkg-config --static"

(cd libffi-3.5.2 && ./configure --prefix=/usr --disable-shared --enable-static --disable-docs >../ffi.log &&
    make -j"$jobs" >>../ffi.log && make install >>../ffi.log)

meson_of() {
    dir=$1
    shift
    meson setup "$dir/build" "$dir" --prefix=/usr --libdir=lib --default-library=static -Dprefer_static=true --buildtype=release "$@" \
        >"$dir.log" || { tail -30 "$dir.log"; exit 1; }
    ninja -C "$dir/build" -j"$jobs" >>"$dir.log" || { tail -30 "$dir.log"; exit 1; }
    meson install -C "$dir/build" >>"$dir.log"
}
meson_of wayland-1.24.0 -Ddocumentation=false -Dtests=false -Ddtd_validation=false
meson_of wayland-protocols-1.45 -Dtests=false
meson_of libxkbcommon-xkbcommon-1.11.0 -Denable-x11=false -Denable-docs=false -Denable-wayland=false \
    -Denable-tools=false -Denable-xkbregistry=false

protocol=/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml
mkdir -p gen
wayland-scanner client-header $protocol gen/xdg-shell-client-protocol.h
wayland-scanner private-code $protocol gen/xdg-shell-protocol.c
cp gen/xdg-shell-client-protocol.h gen/wayland_xdg_shell.h

# Weston's simple client that draws into shared memory
weston=weston-14.0.2
# as Weston's own build finds them
printf '#define HAVE_MEMFD_CREATE 1\n#define HAVE_POSIX_FALLOCATE 1\n' >gen/config.h
cc $CFLAGS $LDFLAGS -s -D_GNU_SOURCE -Igen -I$weston -I$weston/include -o /dist/weston-simple-shm \
    $weston/clients/simple-shm.c $weston/shared/os-compatibility.c gen/xdg-shell-protocol.c -lwayland-client -lffi -lrt

meson_of wl-clipboard-2.2.1 -Dzshcompletiondir=no -Dfishcompletiondir=no
cp /usr/bin/wl-copy /usr/bin/wl-paste /dist/
strip /dist/wl-copy /dist/wl-paste

# pixman, libpng and cairo for Weston's toy toolkit; without fontconfig cairo draws text with its own font
(cd libpng-1.6.50 && ./configure --prefix=/usr --disable-shared --enable-static >../png.log &&
    make -j"$jobs" >>../png.log && make install >>../png.log)
meson_of pixman-0.46.4 -Dtests=disabled -Ddemos=disabled -Dgtk=disabled -Dlibpng=disabled
meson_of cairo-1.18.4 -Dfontconfig=disabled -Dfreetype=disabled -Dpng=enabled -Dzlib=enabled -Dxlib=disabled \
    -Dxcb=disabled -Dtests=disabled -Dglib=disabled -Dspectre=disabled -Dsymbol-lookup=disabled -Dwrap_mode=nodownload

# Weston's clients on its toy toolkit: popup menus, drag and drop, pointer pictures, input
scan() { # protocol file, name
    wayland-scanner client-header "$1" "gen/$2-client-protocol.h"
    wayland-scanner private-code "$1" "gen/$2-protocol.c"
}
protocols=/usr/share/wayland-protocols
scan $weston/protocol/color-management-v1.xml color-management-v1
scan $weston/protocol/text-cursor-position.xml text-cursor-position
scan $protocols/unstable/relative-pointer/relative-pointer-unstable-v1.xml relative-pointer-unstable-v1
scan $protocols/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml pointer-constraints-unstable-v1
scan $protocols/stable/tablet/tablet-v2.xml tablet-unstable-v2
scan $protocols/stable/viewporter/viewporter.xml viewporter
scan $weston/protocol/ivi-application.xml ivi-application
printf '#define DATADIR "/usr/share"\n#define PACKAGE_STRING "weston 14.0.2"\n#define HAVE_XKBCOMMON_COMPOSE 1\n' >>gen/config.h
toolkit="$weston/clients/window.c $weston/shared/os-compatibility.c $weston/shared/cairo-util.c $weston/shared/frame.c
    $weston/shared/image-loader.c $weston/shared/file-util.c $weston/shared/hash.c $weston/shared/config-parser.c $weston/shared/option-parser.c
    $weston/shared/matrix.c gen/color-management-v1-protocol.c gen/text-cursor-position-protocol.c
    gen/relative-pointer-unstable-v1-protocol.c gen/pointer-constraints-unstable-v1-protocol.c
    gen/tablet-unstable-v2-protocol.c gen/viewporter-protocol.c gen/ivi-application-protocol.c gen/xdg-shell-protocol.c"
# libwayland-cursor's static library has a copy of os-compatibility.c of its own
for client in stacking dnd clickdot eventdemo; do
    cc $CFLAGS $LDFLAGS -s -Wl,--allow-multiple-definition -D_GNU_SOURCE -Igen -I$weston -I$weston/include -I$weston/clients \
        -o /dist/weston-$client \
        $weston/clients/$client.c $toolkit $(pkg-config --cflags --libs cairo xkbcommon wayland-cursor wayland-client) \
        -lpng16 -lz -lm -lrt -lutil
done
# the pictures of the toy toolkit's window frames (DATADIR/weston)
mkdir -p /dist/weston-data
cp $weston/data/*.png /dist/weston-data/
cp cairo-1.18.4/COPYING /dist/cairo.licence
cp pixman-0.46.4/COPYING /dist/pixman.licence
cp libpng-1.6.50/LICENSE /dist/libpng.licence

# LVGL with its Wayland driver and widgets demo: the configuration is its template with these options
lvgl=lvgl-9.3.0
sed -e 's/^#if 0 .*/#if 1/' \
    -e 's/\(#define LV_USE_WAYLAND \+\)0/\11/' \
    -e 's/\(#define LV_USE_DEMO_WIDGETS \+\)0/\11/' \
    -e 's/\(#define LV_COLOR_DEPTH \+\)[0-9]\+/\132/' \
    -e 's/\(#define LV_USE_STDLIB_MALLOC \+\)LV_STDLIB_BUILTIN/\1LV_STDLIB_CLIB/' \
    -e 's/\(#define LV_FONT_MONTSERRAT_\(12\|16\|18\|20\|22\|24\) \+\)0/\11/' \
    $lvgl/lv_conf_template.h >gen/lv_conf.h
mkdir -p lvgl-objects
n=0
for source in $(find $lvgl/src $lvgl/demos/widgets -name '*.c'); do
    n=$((n + 1))
    echo "cc $CFLAGS -ffunction-sections -D_GNU_SOURCE -DLV_CONF_INCLUDE_SIMPLE -Igen -I$lvgl -c $source" \
        "-o lvgl-objects/$n.o"
done >compile.sh
echo "$(wc -l <compile.sh) LVGL files"
tr '\n' '\0' <compile.sh | xargs -0 -n1 -P"$jobs" sh -c
cc $CFLAGS $LDFLAGS -s -Wl,--gc-sections -D_GNU_SOURCE -DLV_CONF_INCLUDE_SIMPLE -Igen -I$lvgl -o /dist/lvgl-widgets \
    lvgl.c gen/xdg-shell-protocol.c lvgl-objects/*.o -lwayland-client -lwayland-cursor -lxkbcommon -lffi -lm -lrt

cc $CFLAGS $LDFLAGS -s -o /dist/cat cat.c

cp libffi-3.5.2/LICENSE /dist/libffi.licence
cp wayland-1.24.0/COPYING /dist/wayland.licence
cp libxkbcommon-xkbcommon-1.11.0/LICENSE /dist/libxkbcommon.licence
cp $weston/COPYING /dist/weston.licence
cp wl-clipboard-2.2.1/COPYING /dist/wl-clipboard.licence
cp $lvgl/LICENCE.txt /dist/lvgl.licence
echo built the Wayland programs
