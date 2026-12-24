#!/bin/sh
# Makes bzip2.ll.gz: `build.sh <directory of bzip2 1.0.8>`. It needs clang and LLVM.
here=$(dirname "$(realpath "$0")")
inc=$(mktemp -d)
cat > "$inc/stdlib.h" <<'C'
#define NULL ((void*)0)
static void *malloc(unsigned long n) { return NULL; }
static void free(void *p) {}
C
"$here/../translated/c2ll.sh" clear "$here/bzip2.ll" pack,unpack,input_at,output_at -DBZ_NO_STDIO -I"$inc" -I"$1" \
    "$here/shim.c" "$1"/blocksort.c "$1"/bzlib.c "$1"/compress.c "$1"/crctable.c "$1"/decompress.c "$1"/huffman.c "$1"/randtable.c &&
    gzip -9nf "$here/bzip2.ll" "$here/bzip2.ll.reducible"
