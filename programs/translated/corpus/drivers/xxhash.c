#include "driver.h"
#define XXH_STATIC_LINKING_ONLY
#define XXH_IMPLEMENTATION
#define XXH_VECTOR 0
#include "xxhash.h"
int run_it(void) {
    static unsigned char in[1500];
    text(in, 1500);
    for (int n = 0; n < 1500; n = n * 2 + 3) {
        note_number(XXH32(in, n, 7));
        unsigned long long h = XXH64(in, n, 7);
        note_number(h), note_number(h >> 32);
        h = XXH3_64bits(in, n), note_number(h), note_number(h >> 32);
        XXH128_hash_t k = XXH3_128bits_withSeed(in, n, 99);
        note_number(k.low64), note_number(k.high64 >> 32);
    }
    return noted();
}
