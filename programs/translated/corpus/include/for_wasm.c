/* What Milo has in `c.milo`, for the program that the result is compared with. */
#include <stddef.h>
void *memcpy(void *d, const void *s, size_t n) { char *a = d; const char *b = s; while (n--) *a++ = *b++; return d; }
void *memmove(void *d, const void *s, size_t n) {
    char *a = d; const char *b = s;
    if (a < b) while (n--) *a++ = *b++; else while (n--) a[n] = b[n];
    return d;
}
void *memset(void *d, int c, size_t n) { char *a = d; while (n--) *a++ = c; return d; }
int memcmp(const void *x, const void *y, size_t n) { const unsigned char *a = x, *b = y; for (; n; n--, a++, b++) if (*a != *b) return *a - *b; return 0; }
size_t strlen(const char *s) { size_t n = 0; while (s[n]) n++; return n; }
int strcmp(const char *a, const char *b) { while (*a && *a == *b) a++, b++; return (unsigned char)*a - (unsigned char)*b; }
_Noreturn void abort(void) { __builtin_trap(); }
/* 128 bits, which clang makes from the usual ways of multiplying by halves. */
void __multi3(unsigned long long *out, unsigned long long a, long long ah, unsigned long long b, long long bh) {
    unsigned long long al = (unsigned)a, au = a >> 32, bl = (unsigned)b, bu = b >> 32, x = al * bl, y = au * bl + (x >> 32), z = al * bu + (unsigned)y;
    out[0] = z << 32 | (unsigned)x, out[1] = au * bu + (y >> 32) + (z >> 32) + a * bh + ah * b;
}
