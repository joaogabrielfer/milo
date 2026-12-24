/* An emulator of the Intel 8080, with a test program for it. */
#include "driver.h"
#include <i8080.c>
#include "rom.h"
static unsigned char memory[65536];
static bool done;
static uint8_t rb(void *u, uint16_t a) { return memory[a]; }
static void wb(void *u, uint16_t a, uint8_t v) { memory[a] = v; }
static uint8_t in(void *u, uint8_t p) { return 0; }
static void out(void *u, uint8_t port, uint8_t v) {
    i8080 *c = u;
    if (port == 0) done = true;
    else if (c->c == 2) note_number(c->e);
    else if (c->c == 9) for (uint16_t a = c->d << 8 | c->e; memory[a] != '$'; a++) note_number(memory[a]);
}
int run_it(void) {
    static i8080 c;
    i8080_init(&c);
    c.userdata = &c, c.read_byte = rb, c.write_byte = wb, c.port_in = in, c.port_out = out;
    memcpy(memory + 0x100, rom, sizeof rom);
    c.pc = 0x100;
    memory[0] = 0xD3, memory[1] = 0, memory[5] = 0xD3, memory[6] = 1, memory[7] = 0xC9;
    while (!done) i8080_step(&c);
    note_number(c.cyc);
    return noted();
}
