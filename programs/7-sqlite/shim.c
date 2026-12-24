/* SQLite without an operating system: a database in memory, an allocator that keeps blocks in lists
   by size, and `query`, which runs the SQL in `input` and writes its rows as text in `output`. */
#include <stddef.h>
#include <stdarg.h>
#include "sqlite3.h"

#define HEAP (6 << 20)
static char heap[HEAP] __attribute__((aligned(16)));
static unsigned used;
static void *lists[32];

static int class_of(int n) {
    int k = 4;
    while ((1 << k) < n + 16) k++;
    return k;
}
static void *take(int n) {
    int k = class_of(n);
    void **p = lists[k];
    if (p) {
        lists[k] = *p;
        return p;
    }
    if (used + (1u << k) > HEAP) return 0;
    char *b = heap + used;
    used += 1u << k;
    *(int *)b = k;
    return b + 16;
}
static int room(void *p) { return (1 << *(int *)((char *)p - 16)) - 16; }
static void give(void *p) {
    int k = *(int *)((char *)p - 16);
    *(void **)p = lists[k];
    lists[k] = p;
}
void *memcpy(void *d, const void *s, size_t n);
static void *again(void *p, int n) {
    if (n <= room(p)) return p;
    void *q = take(n);
    if (!q) return 0;
    memcpy(q, p, room(p));
    give(p);
    return q;
}
static int round_up(int n) { return (1 << class_of(n)) - 16; }
static int start(void *x) { return 0; }
static void stop(void *x) {}

/* The parts of C's library that SQLite uses. Words are copied at once if they are aligned. */
void *memcpy(void *d, const void *s, size_t n) {
    char *a = d;
    const char *b = s;
    if ((((size_t)a | (size_t)b) & 3) == 0)
        for (; n >= 4; n -= 4, a += 4, b += 4) *(volatile int *)a = *(const int *)b;
    for (; n; n--) *(volatile char *)a++ = *b++;
    return d;
}
void *memmove(void *d, const void *s, size_t n) {
    char *a = d;
    const char *b = s;
    if (a <= b || a >= b + n) return memcpy(d, s, n);
    while (n--) *(volatile char *)(a + n) = b[n];
    return d;
}
void *memset(void *d, int c, size_t n) {
    char *a = d;
    unsigned w = (c & 255) * 0x01010101u;
    for (; n && ((size_t)a & 3); n--) *(volatile char *)a++ = c;
    for (; n >= 4; n -= 4, a += 4) *(volatile unsigned *)a = w;
    for (; n; n--) *(volatile char *)a++ = c;
    return d;
}
int memcmp(const void *x, const void *y, size_t n) {
    const unsigned char *a = x, *b = y;
    for (; n; n--, a++, b++)
        if (*a != *b) return *a - *b;
    return 0;
}
void *memchr(const void *s, int c, size_t n) {
    for (const unsigned char *p = s; n; n--, p++)
        if (*p == (unsigned char)c) return (void *)p;
    return 0;
}
size_t strlen(const char *s) {
    const char *p = s;
    while (*(volatile const char *)p) p++;
    return p - s;
}
int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return (unsigned char)*a - (unsigned char)*b;
}
int strncmp(const char *a, const char *b, size_t n) {
    for (; n && *a && *a == *b; n--) a++, b++;
    return n ? (unsigned char)*a - (unsigned char)*b : 0;
}
char *strchr(const char *s, int c) {
    for (; *s != (char)c; s++)
        if (!*s) return 0;
    return (char *)s;
}
char *strrchr(const char *s, int c) {
    char *found = 0;
    do if (*s == (char)c) found = (char *)s;
    while (*s++);
    return found;
}
size_t strspn(const char *s, const char *set) {
    size_t n = 0;
    while (s[n] && strchr(set, s[n])) n++;
    return n;
}
size_t strcspn(const char *s, const char *set) {
    size_t n = 0;
    while (s[n] && !strchr(set, s[n])) n++;
    return n;
}

/* SQLite mentions these, but never calls them with the memory and the options that it has here. */
void *malloc(size_t n) { return 0; }
void free(void *p) {}
void *realloc(void *p, size_t n) { return 0; }
struct tm;
struct tm *gmtime(const long *t) { return 0; }
size_t strftime(char *s, size_t n, const char *f, const struct tm *t) { return 0; }

/* What clang calls to multiply 128-bit numbers. */
typedef union { __int128 all; struct { unsigned long long low, high; }; } wide;
__int128 __multi3(__int128 x, __int128 y) {
    wide a = {x}, b = {y}, r;
    unsigned long long a0 = (unsigned)a.low, a1 = a.low >> 32, b0 = (unsigned)b.low, b1 = b.low >> 32;
    unsigned long long low = a0 * b0, mid = a1 * b0 + (low >> 32), mid2 = a0 * b1 + (unsigned)mid;
    r.low = mid2 << 32 | (unsigned)low;
    r.high = a1 * b1 + (mid >> 32) + (mid2 >> 32) + a.high * b.low + a.low * b.high;
    return r.all;
}

/* A file system without files. */
static int no_open(sqlite3_vfs *v, const char *name, sqlite3_file *f, int flags, int *out) {
    f->pMethods = 0;
    return SQLITE_CANTOPEN;
}
static int no_delete(sqlite3_vfs *v, const char *name, int sync) { return SQLITE_OK; }
static int no_access(sqlite3_vfs *v, const char *name, int flags, int *out) { return *out = 0, SQLITE_OK; }
static int same_path(sqlite3_vfs *v, const char *name, int n, char *out) {
    return sqlite3_snprintf(n, out, "%s", name), SQLITE_OK;
}
static int not_random(sqlite3_vfs *v, int n, char *out) {
    for (int i = 0; i < n; i++) out[i] = i * 41 + 7;
    return n;
}
static int no_sleep(sqlite3_vfs *v, int n) { return n; }
static int no_time(sqlite3_vfs *v, sqlite3_int64 *t) { return *t = 0, SQLITE_OK; }
static int no_error(sqlite3_vfs *v, int n, char *s) { return 0; }

int sqlite3_os_init(void) {
    static sqlite3_vfs none = {2, sizeof(sqlite3_file), 64, 0, "none", 0, no_open, no_delete, no_access, same_path,
                               0, 0, 0, 0, not_random, no_sleep, 0, no_error, no_time};
    return sqlite3_vfs_register(&none, 1);
}
int sqlite3_os_end(void) { return SQLITE_OK; }

char input[1 << 18];
char output[1 << 16];
static int written;

static void put(const char *s) {
    while (*s && written < (int)sizeof output) output[written++] = *s++;
}
static int row(void *x, int n, char **values, char **names) {
    for (int i = 0; i < n; i++) {
        if (i) put("|");
        if (values[i]) put(values[i]);
    }
    put("\n");
    return 0;
}

static sqlite3 *db;
__attribute__((export_name("input_at"))) char *input_at(void) { return input; }
__attribute__((export_name("output_at"))) char *output_at(void) { return output; }
/* Runs the SQL in `input`, which ends with a zero, and returns how many bytes of rows there are. */
__attribute__((export_name("query"))) int query(void) {
    written = 0;
    if (!db) {
        static const sqlite3_mem_methods memory = {take, give, again, room, round_up, start, stop, 0};
        sqlite3_config(SQLITE_CONFIG_MALLOC, &memory);
        if (sqlite3_open_v2(":memory:", &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_MEMORY, 0)) {
            put("can't open: ");
            put(sqlite3_errmsg(db));
            return written;
        }
    }
    if (sqlite3_exec(db, input, row, 0, 0)) {
        put("error: ");
        put(sqlite3_errmsg(db));
        put("\n");
    }
    return written;
}
