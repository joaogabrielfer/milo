#include "libc.h"

static char heap[3 << 20] __attribute__((aligned(16)));
static size_t used;
static unsigned sum = 17, seed = 1;
int noted_errno;

#ifdef FIRST_NOTES /* Only the first few, to find where two results become different. */
static int left = FIRST_NOTES;
void note_number(long n) { if (left > 0) left--, sum = (sum ^ (unsigned)n) * 16777619u + 1; }
#else
void note_number(long n) { sum = (sum ^ (unsigned)n) * 16777619u + 1; }
#endif
void note_text(long at) { const char *s = (const char *)at; while (*s) note_number(*s++); }
unsigned noted(void) { return sum; }

void *malloc(size_t n) {
    size_t *p = (size_t *)(heap + used);
    n = (n + 15) & ~(size_t)15;
    if (used + n + 16 > sizeof heap) return 0;
    *p = n;
    used += n + 16;
    return (char *)p + 16;
}
void *calloc(size_t a, size_t b) { void *p = malloc(a * b); return p ? memset(p, 0, a * b) : 0; }
void free(void *p) {}
void *realloc(void *p, size_t n) {
    void *q = malloc(n);
    if (p && q) { size_t old = *(size_t *)((char *)p - 16); memcpy(q, p, old < n ? old : n); }
    return q;
}
void srand(unsigned n) { seed = n; }
int rand(void) { seed = seed * 1103515245u + 12345u; return seed / 65536u % 32768u; }
int abs(int x) { return x < 0 ? -x : x; }
long labs(long x) { return x < 0 ? -x : x; }

int isdigit(int c) { return c >= '0' && c <= '9'; }
int isupper(int c) { return c >= 'A' && c <= 'Z'; }
int islower(int c) { return c >= 'a' && c <= 'z'; }
int isalpha(int c) { return isupper(c) || islower(c); }
int isalnum(int c) { return isalpha(c) || isdigit(c); }
int isspace(int c) { return c == ' ' || (c >= 9 && c <= 13); }
int isxdigit(int c) { return isdigit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }
int isprint(int c) { return c >= 32 && c < 127; }
int ispunct(int c) { return isprint(c) && c != ' ' && !isalnum(c); }
int toupper(int c) { return islower(c) ? c - 32 : c; }
int tolower(int c) { return isupper(c) ? c + 32 : c; }
int atoi(const char *s) {
    int n = 0, minus = 0;
    while (isspace(*s)) s++;
    if (*s == '-' || *s == '+') minus = *s++ == '-';
    while (isdigit(*s)) n = n * 10 + (*s++ - '0');
    return minus ? -n : n;
}
long atol(const char *s) { return atoi(s); }
long long atoll(const char *s) { return atoi(s); }
div_t div(int a, int b) { return (div_t){a / b, a % b}; }

char *strcpy(char *d, const char *s) { memcpy(d, s, strlen(s) + 1); return d; }
char *strncpy(char *d, const char *s, size_t n) {
    size_t i = 0;
    for (; i < n && s[i]; i++) d[i] = s[i];
    for (; i < n; i++) d[i] = 0;
    return d;
}
char *strcat(char *d, const char *s) { strcpy(d + strlen(d), s); return d; }
int strncmp(const char *a, const char *b, size_t n) {
    for (; n; n--, a++, b++) if (*a != *b || !*a) return (unsigned char)*a - (unsigned char)*b;
    return 0;
}
char *strchr(const char *s, int c) { for (;; s++) { if (*s == (char)c) return (char *)s; if (!*s) return 0; } }
char *strrchr(const char *s, int c) { char *r = 0; for (;; s++) { if (*s == (char)c) r = (char *)s; if (!*s) return r; } }
char *strstr(const char *s, const char *t) { size_t n = strlen(t); for (;; s++) { if (!strncmp(s, t, n)) return (char *)s; if (!*s) return 0; } }
void *memchr(const void *s, int c, size_t n) { const unsigned char *p = s; for (; n; n--, p++) if (*p == (unsigned char)c) return (void *)p; return 0; }
char *strdup(const char *s) { return strcpy(malloc(strlen(s) + 1), s); }
char *strtok(char *s, const char *between) {
    static char *next;
    if (!s) s = next;
    while (*s && strchr(between, *s)) s++;
    if (!*s) return next = s, (char *)0;
    char *start = s;
    while (*s && !strchr(between, *s)) s++;
    next = *s ? s + 1 : s;
    *s = 0;
    return start;
}
int strcasecmp(const char *a, const char *b) { while (*a && tolower(*a) == tolower(*b)) a++, b++; return tolower(*a) - tolower(*b); }

/* Heap sort. */
static void swap(char *a, char *b, size_t n) { while (n--) { char t = *a; *a++ = *b; *b++ = t; } }
static void sink(char *a, size_t i, size_t n, size_t w, int (*f)(const void *, const void *)) {
    for (;;) {
        size_t k = 2 * i + 1;
        if (k >= n) return;
        if (k + 1 < n && f(a + k * w, a + (k + 1) * w) < 0) k++;
        if (f(a + i * w, a + k * w) >= 0) return;
        swap(a + i * w, a + k * w, w);
        i = k;
    }
}
void qsort(void *p, size_t n, size_t w, int (*f)(const void *, const void *)) {
    char *a = p;
    for (size_t i = n / 2; i-- > 0;) sink(a, i, n, w, f);
    for (size_t k = n; k-- > 1;) { swap(a, a + k * w, w); sink(a, 0, k, w, f); }
}
