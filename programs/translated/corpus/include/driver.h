#pragma once
#include "libc.h"

/* Text that repeats itself, but not too much. */
static void text(unsigned char *p, int n) {
    static const char *const words[] = {"the ", "tree ", "of ", "memory ", "a ", "number ", "is ", "small, ", "and ", "then ", "it ", "grows. "};
    unsigned x = 12345;
    for (int i = 0; i < n;) {
        x = x * 1103515245u + 12345u;
        const char *w = words[(x >> 16) % 12];
        while (*w && i < n) p[i++] = *w++;
        if ((x >> 24) % 7 == 0 && i < n) p[i++] = '0' + (x >> 8) % 10;
    }
}
static void note_bytes(const void *p, int n) { const unsigned char *b = p; while (n-- > 0) note_number(*b++); }
