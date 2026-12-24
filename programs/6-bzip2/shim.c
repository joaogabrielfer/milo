/* What the translated library is called through: compresses `input` (n bytes) into `output`, or the
   other way around, and returns how many bytes that gave. Memory comes from a bump allocator. */
#include "bzlib.h"

#define ROOM (1 << 18)
char input[ROOM];
char output[ROOM];
static char heap[1500000] __attribute__((aligned(16)));
static unsigned used;

static void *take(void *o, int n, int m) {
    void *p = heap + used;
    used += (n * m + 15) & ~15;
    return used > sizeof heap ? 0 : p;
}
static void give(void *o, void *p) {}
void bz_internal_error(int code) { __builtin_trap(); }

__attribute__((export_name("input_at"))) char *input_at(void) { return input; }
__attribute__((export_name("output_at"))) char *output_at(void) { return output; }

__attribute__((export_name("pack"))) int pack(int n) {
    bz_stream s = {input, n, 0, 0, output, ROOM, 0, 0, 0, take, give, 0};
    used = 0;
    if (BZ2_bzCompressInit(&s, 1, 0, 0) != BZ_OK) return -1;
    if (BZ2_bzCompress(&s, BZ_FINISH) != BZ_STREAM_END) return -2;
    return s.total_out_lo32;
}
__attribute__((export_name("unpack"))) int unpack(int n) {
    bz_stream s = {input, n, 0, 0, output, ROOM, 0, 0, 0, take, give, 0};
    used = 0;
    if (BZ2_bzDecompressInit(&s, 0, 0) != BZ_OK) return -1;
    if (BZ2_bzDecompress(&s) != BZ_STREAM_END) return -2;
    return s.total_out_lo32;
}
