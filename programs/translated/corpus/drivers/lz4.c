#include "driver.h"
#include <lz4.c>
#include <lz4hc.c>
int run_it(void) {
    static char in[8000], out[9000], back[8000];
    text((unsigned char *)in, 8000);
    int n = LZ4_compress_default(in, out, 8000, 9000);
    note_number(n), note_bytes(out, n), note_number(LZ4_decompress_safe(out, back, n, 8000)), note_number(memcmp(in, back, 8000));
    n = LZ4_compress_HC(in, out, 8000, 9000, 6);
    note_number(n), note_bytes(out, n), note_number(LZ4_decompress_safe(out, back, n, 8000)), note_number(memcmp(in, back, 8000));
    return noted();
}
