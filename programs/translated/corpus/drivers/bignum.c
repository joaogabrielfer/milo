#include "driver.h"
#undef printf
#define sprintf(p, f, x) hex(p, x)
static int hex(char *p, unsigned x) { for (int i = 28; i >= 0; i -= 4) *p++ = "0123456789abcdef"[x >> i & 15]; return *p = 0, 8; }
#define sscanf(p, f, x) unhex(p, x)
static int unhex(const char *p, void *to) { unsigned x = 0; for (int i = 0; i < 8 && isxdigit(*p); i++, p++) x = x * 16 + (isdigit(*p) ? *p - '0' : (*p | 32) - 'a' + 10); *(unsigned *)to = x; return 1; }
#include <bn.c>
int run_it(void) {
    struct bn a, b, c, d;
    static char s[600];
    bignum_from_int(&a, 1);
    for (int i = 2; i < 60; i++) { bignum_from_int(&b, i); bignum_mul(&a, &b, &c); bignum_assign(&a, &c); }
    bignum_to_string(&a, s, 512), note_text((long)s);
    bignum_from_int(&b, 1000003), bignum_divmod(&a, &b, &c, &d);
    note_number(bignum_to_int(&d));
    bignum_rshift(&a, &b, 37), bignum_lshift(&b, &c, 5), bignum_xor(&a, &c, &d), bignum_sub(&a, &b, &c);
    bignum_to_string(&d, s, 512), note_text((long)s), bignum_to_string(&c, s, 512), note_text((long)s);
    note_number(bignum_cmp(&a, &c));
    return noted();
}
