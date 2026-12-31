// Between the allocators and the shrinkers (shrink.c).
#pragma once

unsigned long lx_shrink(void); // asks every cache for its memory; the objects freed
