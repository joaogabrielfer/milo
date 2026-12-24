#include "driver.h"
#include "heatshrink_encoder.h"
#include "heatshrink_decoder.h"
static heatshrink_encoder e;
static heatshrink_decoder d;
int run_it(void) {
    static unsigned char in[2000], out[3000], back[2000];
    size_t n = 0, at = 0, k;
    text(in, 2000);
    heatshrink_encoder_reset(&e), heatshrink_decoder_reset(&d);
    while (at < 2000) {
        heatshrink_encoder_sink(&e, in + at, 2000 - at, &k), at += k;
        if (at == 2000) heatshrink_encoder_finish(&e);
        do { heatshrink_encoder_poll(&e, out + n, 3000 - n, &k), n += k; } while (k);
    }
    while (heatshrink_encoder_finish(&e) == HSER_FINISH_MORE) heatshrink_encoder_poll(&e, out + n, 3000 - n, &k), n += k;
    note_number(n), note_bytes(out, n);
    size_t m = 0;
    for (at = 0; at < n;) {
        heatshrink_decoder_sink(&d, out + at, n - at, &k), at += k;
        do { heatshrink_decoder_poll(&d, back + m, 2000 - m, &k), m += k; } while (k);
    }
    note_number(m), note_number(memcmp(in, back, 2000));
    return noted();
}
