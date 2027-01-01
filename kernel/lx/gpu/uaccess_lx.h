// Force-included into every build of Linux's GPU drivers (drm.sh, build.sh). A driver's code runs on tables without
// the program's pages, and Linux is built without its alternatives being patched, so the inline copies and the
// `unsafe_*_user` accesses of x86 would dereference a program's address directly. Every one of them is turned into the
// checked call (emul/user.c); the drivers' source stays unchanged. build.sh fails on a module that still has one.
#ifndef __ASSEMBLY__
#include <linux/uaccess.h>

#define __copy_from_user(to, from, n) _copy_from_user(to, from, n)
#define __copy_to_user(to, from, n) _copy_to_user(to, from, n)
#define __copy_from_user_inatomic(to, from, n) _copy_from_user(to, from, n)
#define __copy_to_user_inatomic(to, from, n) _copy_to_user(to, from, n)
#define __copy_from_user_inatomic_nocache(to, from, n) _copy_from_user(to, from, n)
#define copy_from_user_inatomic_nontemporal(to, from, n) _copy_from_user(to, from, n)

#undef user_access_begin
#undef user_read_access_begin
#undef user_write_access_begin
#undef user_access_end
#undef user_read_access_end
#undef user_write_access_end
#undef unsafe_put_user
#undef unsafe_get_user
#define user_access_begin(at, size) likely(access_ok(at, size))
#define user_read_access_begin(at, size) user_access_begin(at, size)
#define user_write_access_begin(at, size) user_access_begin(at, size)
#define user_access_end() do { } while (0)
#define user_read_access_end() do { } while (0)
#define user_write_access_end() do { } while (0)
#define unsafe_put_user(x, at, label) do { if (put_user(x, at)) goto label; } while (0)
#define unsafe_get_user(x, at, label) do { if (get_user(x, at)) goto label; } while (0)
#endif
