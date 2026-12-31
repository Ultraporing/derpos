// selftest.c and fpu_test.c.
#pragma once

long lx_fpu_sum(long terms); // the sum of 1/n^2 up to `terms`, times 1000; only between kernel_fpu_begin and _end
