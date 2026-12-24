#include "driver.h"
#include "sha1.h"
#include "sha256.h"
#include "md5.h"
#include "md2.h"
#include "des.h"
#include "blowfish.h"
#include "aes.h"
#include "arcfour.h"
#include "base64.h"
int run_it(void) {
    static unsigned char in[300], out[500];
    text(in, 300);
    { SHA1_CTX c; sha1_init(&c), sha1_update(&c, in, 300), sha1_final(&c, out), note_bytes(out, 20); }
    { SHA256_CTX c; sha256_init(&c), sha256_update(&c, in, 300), sha256_final(&c, out), note_bytes(out, 32); }
    { MD5_CTX c; md5_init(&c), md5_update(&c, in, 300), md5_final(&c, out), note_bytes(out, 16); }
    { MD2_CTX c; md2_init(&c), md2_update(&c, in, 100), md2_final(&c, out), note_bytes(out, 16); }
    { static BYTE s[3][16][6]; three_des_key_setup(in, s, DES_ENCRYPT), three_des_crypt(in, out, s), note_bytes(out, 8); }
    { static BLOWFISH_KEY k; blowfish_key_setup(in, &k, 8), blowfish_encrypt(in, out, &k), note_bytes(out, 8), blowfish_decrypt(out, out, &k), note_bytes(out, 8); }
    { WORD k[60]; aes_key_setup(in, k, 256); aes_encrypt_ctr(in, 100, out, k, 256, in + 50), note_bytes(out, 100); aes_encrypt(in, out, k, 256), aes_decrypt(out, out, k, 256), note_bytes(out, 16); }
    { static BYTE s[256]; arcfour_key_setup(s, in, 10), arcfour_generate_stream(s, out, 100), note_bytes(out, 100); }
    int n = base64_encode(in, out, 300, 1);
    note_bytes(out, n), note_number(base64_decode(out, out, n));
    return noted();
}
