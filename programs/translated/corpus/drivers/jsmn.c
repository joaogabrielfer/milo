#include "driver.h"
#include "jsmn.h"
int run_it(void) {
    static const char s[] = "{\"name\": \"milo\", \"list\": [1, -2, 3.5e7, true, null, {\"deep\": [[], {}]}], \"text\": \"a \\\"b\\\" \\u00e9\\n\"}";
    jsmntok_t t[64];
    jsmn_parser p;
    for (int n = sizeof s - 1; n > 0; n -= 17) {
        jsmn_init(&p);
        int k = jsmn_parse(&p, s, n, t, 64);
        note_number(k);
        for (int i = 0; i < k; i++) note_number(t[i].type), note_number(t[i].start), note_number(t[i].end), note_number(t[i].size);
    }
    return noted();
}
