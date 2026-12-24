#include "driver.h"
#include "zstd.h"
#include "packed.h"
int run_it(void) {
    static unsigned char back[8000], in[8000];
    size_t n = ZSTD_decompress(back, 8000, packed, sizeof packed);
    note_number(n), note_bytes(back, 6000);
    text(in, 6000), note_number(memcmp(in, back, 6000));
    return noted();
}
