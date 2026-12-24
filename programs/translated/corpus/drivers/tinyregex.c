#include "driver.h"
#include <re.c>
int run_it(void) {
    static const char *const patterns[] = {"[Hh]ello", "^\\d+$", "\\w+\\s\\w+", "[^a-z]+x?", "a.*b", "num.er", "\\d\\d*", "gr[a-z]+\\."};
    static const char *const texts[] = {"say hello", "12345", "one two", "ABCx", "a lot of b", "a number is 42, and it grows.", ""};
    for (int i = 0; i < 8; i++)
        for (int k = 0; k < 7; k++) { int n = 0; note_number(re_match(patterns[i], texts[k], &n)), note_number(n); }
    return noted();
}
