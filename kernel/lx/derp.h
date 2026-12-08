/*
 * What a module may ask of the DerpOS kernel. The kernel's side is in src/lx/exports.rs. Both use the System V
 * calling convention, as Linux code does.
 */
#pragma once

void dk_log(const char *text, unsigned long length);
void *dk_alloc(unsigned long size);
void dk_free(void *memory);
