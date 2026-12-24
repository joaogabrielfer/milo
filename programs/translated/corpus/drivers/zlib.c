#include "driver.h"
#include "zlib.h"
int run_it(void) {
    static unsigned char in[6000], out[8000], back[6000];
    text(in, 6000);
    for (int level = 1; level <= 9; level += 4) {
        uLongf n = 8000, m = 6000;
        note_number(compress2(out, &n, in, 6000, level)), note_number(n), note_bytes(out, n);
        note_number(uncompress(back, &m, out, n)), note_number(m), note_number(memcmp(in, back, 6000));
    }
    note_number(crc32(0, in, 6000)), note_number(adler32(1, in, 6000));
    return noted();
}
