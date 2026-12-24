#include "driver.h"
#define QOI_IMPLEMENTATION
#define QOI_NO_STDIO
#include "qoi.h"
int run_it(void) {
    static unsigned char in[48 * 48 * 4];
    for (int y = 0, i = 0; y < 48; y++) for (int x = 0; x < 48; x++) in[i++] = x * 3, in[i++] = y / 8 * 30, in[i++] = (x * y) / 64, in[i++] = x < 40 ? 255 : 128;
    qoi_desc d = {48, 48, 4, 0}, e;
    int n;
    void *q = qoi_encode(in, &d, &n);
    note_number(n), note_bytes(q, n);
    unsigned char *back = qoi_decode(q, n, &e, 4);
    note_number(memcmp(in, back, sizeof in)), note_number(e.width);
    return noted();
}
