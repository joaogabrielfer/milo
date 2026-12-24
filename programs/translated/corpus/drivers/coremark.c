#include "driver.h"
volatile int seed1_volatile = 0, seed2_volatile = 0, seed3_volatile = 0x66, seed4_volatile = 1, seed5_volatile = 0;
int coremark_main(void);
int run_it(void) { coremark_main(); return noted(); }
