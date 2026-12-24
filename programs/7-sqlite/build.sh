#!/bin/sh
# Makes sqlite.ll.gz: `build.sh <directory of SQLite's amalgamation>`. It needs clang and LLVM.
here=$(dirname "$(realpath "$0")")
inc=$(mktemp -d)
for h in stdio stdlib string assert ctype math time; do echo '#include "all.h"' > "$inc/$h.h"; done
cat > "$inc/all.h" <<'C'
#pragma once
#include <stddef.h>
#define assert(x) ((void)0)
void *memcpy(void *, const void *, size_t); void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t); int memcmp(const void *, const void *, size_t);
void *memchr(const void *, int, size_t); size_t strlen(const char *);
int strcmp(const char *, const char *); int strncmp(const char *, const char *, size_t);
char *strchr(const char *, int); char *strrchr(const char *, int);
void *malloc(size_t); void free(void *); void *realloc(void *, size_t);
typedef long time_t; struct tm { int tm_sec, tm_min, tm_hour, tm_mday, tm_mon, tm_year; };
struct tm *gmtime(const time_t *); size_t strftime(char *, size_t, const char *, const struct tm *);
size_t strspn(const char *, const char *); size_t strcspn(const char *, const char *);
C
"$here/../translated/c2ll.sh" clear "$here/sqlite.ll" input_at,output_at,query \
    -I"$inc" -I"$1" -DSQLITE_OS_OTHER=1 -DSQLITE_THREADSAFE=0 -DSQLITE_OMIT_FLOATING_POINT -DSQLITE_OMIT_WAL \
    -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_OMIT_DATETIME_FUNCS -DSQLITE_OMIT_LOCALTIME -DSQLITE_OMIT_JSON \
    -DSQLITE_OMIT_DEPRECATED -DSQLITE_OMIT_SHARED_CACHE -DSQLITE_OMIT_PROGRESS_CALLBACK -DSQLITE_OMIT_UTF16 -DSQLITE_OMIT_TRACE \
    -DSQLITE_OMIT_COMPILEOPTION_DIAGS -DSQLITE_DEFAULT_MEMSTATUS=0 -DSQLITE_DQS=0 -DSQLITE_TEMP_STORE=3 -DSQLITE_DEFAULT_LOOKASIDE=0,0 \
    -DSQLITE_BYTEORDER=1234 -DSQLITE_MAX_MMAP_SIZE=0 -DSQLITE_DEFAULT_CACHE_SIZE=500 \
    "$here/shim.c" "$1/sqlite3.c" &&
    gzip -9nf "$here/sqlite.ll" "$here/sqlite.ll.reducible"
