#include "driver.h"
#include <siphash.c>
#undef ROTL
#undef SIPROUND
#undef U8TO32_LE
#undef U32TO8_LE
#undef cROUNDS
#undef dROUNDS
#undef TRACE
#include <halfsiphash.c>
int run_it(void) {
    unsigned char in[64], key[16], out[16];
    text(in, 64), text(key, 16);
    for (int n = 0; n < 64; n += 5) siphash(in, n, key, out, n % 2 ? 8 : 16), note_bytes(out, 8), halfsiphash(in, n, key, out, n % 2 ? 4 : 8), note_bytes(out, 4);
    return noted();
}
