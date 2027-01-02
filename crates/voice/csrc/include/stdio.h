/* libopus only prints from debug/assertion paths, which are compiled out. */
#ifndef CLOS_STDIO_H
#define CLOS_STDIO_H
#include <stddef.h>
#include <stdarg.h>
typedef struct FILE FILE;
extern FILE *stderr;
extern FILE *stdout;
int fprintf(FILE *f, const char *fmt, ...);
int printf(const char *fmt, ...);
#endif
