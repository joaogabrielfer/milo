#include "driver.h"
#include <monocypher.c>
int run_it(void) {
    unsigned char in[200], key[32], out[264], mac[16], p[32], q[32];
    text(in, 200), text(key, 32);
    crypto_blake2b(out, 64, in, 200), note_bytes(out, 64);
    crypto_poly1305(mac, in, 200, key), note_bytes(mac, 16);
    crypto_aead_lock(out, mac, key, in, 0, 0, in, 200), note_bytes(out, 200), note_bytes(mac, 16);
    crypto_x25519_public_key(p, key), note_bytes(p, 32);
    crypto_x25519(q, key, p), note_bytes(q, 32);
    return noted();
}
