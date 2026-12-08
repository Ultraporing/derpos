/* The first module: it proves loading, relocation and the calls in both directions. */
#include "derp.h"

static const char greeting[] = "hello from a C module";
static int counter = 40;
static int zeroed[64];

static int twice(int value) { return value * 2; }
static int (*const table[])(int) = { twice };

int init_module(void)
{
	char *copy = dk_alloc(sizeof(greeting));
	unsigned long i;

	if (!copy)
		return -1;
	for (i = 0; i < sizeof(greeting); i++)
		copy[i] = greeting[i];
	dk_log(copy, sizeof(greeting) - 1);
	dk_free(copy);
	counter += 2;
	zeroed[63] = table[0](counter);
	return zeroed[63] + zeroed[0];
}
