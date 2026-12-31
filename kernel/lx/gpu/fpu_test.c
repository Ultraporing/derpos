// Code with doubles, built as Linux's display code is.
#include "selftest.h"

long lx_fpu_sum(long terms)
{
	double sum = 0;
	long n;

	for (n = 1; n <= terms; n++)
		sum += 1.0 / ((double)n * n);
	return (long)(sum * 1000);
}
