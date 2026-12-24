/* As much of the C library as the programs of the corpus need. What they print goes into a sum
   (`note_…`), which is their result. */
#pragma once
#include <limits.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

void *memcpy(void *, const void *, size_t);
void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t);
int memcmp(const void *, const void *, size_t);
size_t strlen(const char *);
int strcmp(const char *, const char *);
_Noreturn void abort(void);

void *malloc(size_t);
void *calloc(size_t, size_t);
void *realloc(void *, size_t);
void free(void *);
void qsort(void *, size_t, size_t, int (*)(const void *, const void *));
int rand(void);
void srand(unsigned);
int abs(int);
long labs(long);
int atoi(const char *);
long atol(const char *);
long long atoll(const char *);
typedef struct { int quot, rem; } div_t;
div_t div(int, int);
char *strtok(char *, const char *);
int strcasecmp(const char *, const char *);
char *strcpy(char *, const char *);
char *strncpy(char *, const char *, size_t);
char *strcat(char *, const char *);
int strncmp(const char *, const char *, size_t);
char *strchr(const char *, int);
char *strrchr(const char *, int);
char *strstr(const char *, const char *);
void *memchr(const void *, int, size_t);
char *strdup(const char *);
int isdigit(int), isalpha(int), isalnum(int), isspace(int), isupper(int), islower(int), isxdigit(int), ispunct(int), isprint(int), toupper(int), tolower(int);

void note_number(long);
void note_text(long);
unsigned noted(void);

#define NOTE(x) _Generic((x), char *: note_text, const char *: note_text, default: note_number)((long)(x));
#define N1(a) NOTE(a)
#define N2(a, ...) NOTE(a) N1(__VA_ARGS__)
#define N3(a, ...) NOTE(a) N2(__VA_ARGS__)
#define N4(a, ...) NOTE(a) N3(__VA_ARGS__)
#define N5(a, ...) NOTE(a) N4(__VA_ARGS__)
#define N6(a, ...) NOTE(a) N5(__VA_ARGS__)
#define N7(a, ...) NOTE(a) N6(__VA_ARGS__)
#define N8(a, ...) NOTE(a) N7(__VA_ARGS__)
#define N9(a, ...) NOTE(a) N8(__VA_ARGS__)
#define N10(a, ...) NOTE(a) N9(__VA_ARGS__)
#define PICK(a, b, c, d, e, f, g, h, i, j, k, ...) k
#define NOTES(...) PICK(__VA_ARGS__, N10, N9, N8, N7, N6, N5, N4, N3, N2, N1, 0)(__VA_ARGS__)
#define printf(...) ({ NOTES(__VA_ARGS__) 0; })
#define fprintf(file, ...) printf(__VA_ARGS__)
#define puts(s) printf(s)
#define putchar(c) printf((int)(c))
#define perror(s) printf(s)
#define fflush(f) 0
#define stdout 1
#define stderr 2
#define exit(n) abort()
#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1
#define RAND_MAX 2147483647
#undef assert
#define assert(x) ((x) ? (void)0 : abort())
#define static_assert _Static_assert
#define time(p) 1
#define clock() 1
#define CLOCKS_PER_SEC 1
#define PRIu64 "llu"
#define PRId64 "lld"
#define PRIu32 "u"
#define PRId32 "d"
#define errno noted_errno
extern int noted_errno;
typedef long time_t, clock_t;
