#include "driver.h"
#include <brotli/decode.h>
#include "packed.h"
int run_it(void) {
    static unsigned char back[8000], in[8000];
    size_t n = 8000;
    note_number(BrotliDecoderDecompress(sizeof packed, packed, &n, back)), note_number(n), note_bytes(back, n);
    text(in, 6000), note_number(memcmp(in, back, 6000));
    return noted();
}
