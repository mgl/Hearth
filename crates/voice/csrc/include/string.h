#ifndef HEARTH_STRING_H
#define HEARTH_STRING_H
#include <stddef.h>
/* Provided by Rust's compiler-builtins on wasm32. */
void *memcpy(void *restrict d, const void *restrict s, size_t n);
void *memmove(void *d, const void *s, size_t n);
void *memset(void *d, int c, size_t n);
int memcmp(const void *a, const void *b, size_t n);
size_t strlen(const char *s); /* std */
int strcmp(const char *a, const char *b);
#endif
