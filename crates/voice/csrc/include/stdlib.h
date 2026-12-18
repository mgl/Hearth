/* Minimal libc surface for libopus on wasm32-unknown-unknown.
   malloc/free are provided by the Rust side (src/wasm_libc.rs). */
#ifndef HEARTH_STDLIB_H
#define HEARTH_STDLIB_H
#include <stddef.h>
void *malloc(size_t size);
void *calloc(size_t n, size_t size);
void *realloc(void *p, size_t size);
void free(void *p);
void abort(void) __attribute__((noreturn));
static inline int abs(int x) { return x < 0 ? -x : x; }
static inline long labs(long x) { return x < 0 ? -x : x; }
#endif
