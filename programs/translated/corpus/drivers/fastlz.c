#include "driver.h"
#include <fastlz.c>
int run_it(void) {
    static unsigned char in[6000], out[8000], back[6000];
    text(in, 6000);
    for (int level = 1; level < 3; level++) {
        int n = fastlz_compress_level(level, in, 6000, out);
        note_number(n), note_bytes(out, n);
        note_number(fastlz_decompress(out, n, back, 6000)), note_number(memcmp(in, back, 6000));
    }
    return noted();
}
