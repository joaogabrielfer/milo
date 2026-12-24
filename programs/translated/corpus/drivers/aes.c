#include "driver.h"
#define CTR 1
#define CBC 1
#define ECB 1
#include <aes.c>
int run_it(void) {
    struct AES_ctx c;
    unsigned char key[16], iv[16], b[256];
    text(key, 16), text(iv, 16), text(b, 256);
    AES_init_ctx_iv(&c, key, iv);
    AES_ECB_encrypt(&c, b), note_bytes(b, 256);
    AES_ECB_decrypt(&c, b), note_bytes(b, 256);
    AES_CBC_encrypt_buffer(&c, b, 256), note_bytes(b, 256);
    AES_ctx_set_iv(&c, iv);
    AES_CBC_decrypt_buffer(&c, b, 256), note_bytes(b, 256);
    AES_CTR_xcrypt_buffer(&c, b, 200), note_bytes(b, 256);
    return noted();
}
