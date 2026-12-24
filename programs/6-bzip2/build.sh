#!/bin/sh
# Makes bzip2.wasm: `build.sh <zig> <directory of bzip2 1.0.8>`.
here=$(dirname "$(realpath "$0")")
inc=$(mktemp -d)
cat > "$inc/stdlib.h" <<'C'
#define NULL ((void*)0)
static void *malloc(unsigned long n) { return NULL; }
static void free(void *p) {}
C
"$1" cc -target wasm32-freestanding -O2 -w -s -DBZ_NO_STDIO -mcpu=mvp -I"$inc" -I"$2" -nostdlib -Wl,--no-entry -Wl,-z,stack-size=65536 \
    -o "$here/bzip2.wasm" "$here/shim.c" "$2"/blocksort.c "$2"/bzlib.c "$2"/compress.c "$2"/crctable.c "$2"/decompress.c "$2"/huffman.c "$2"/randtable.c
