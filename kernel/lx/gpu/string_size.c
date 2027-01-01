// Linux's `string_get_size` (xe prints sizes with it): the build cuts the function out of lib/string_helpers.c,
// unchanged, into string_size.inc. The rest of that file needs parts of Linux no driver here asks for.
#include <linux/export.h>
#include <linux/kernel.h>
#include <linux/math64.h>
#include <linux/string_helpers.h>
#include "string_size.inc"
