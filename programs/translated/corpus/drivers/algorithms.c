#include "driver.h"
#ifdef NO_ARGUMENTS
int its_main(void);
#define its_main(n, v) its_main()
#else
int its_main(int, char **);
#endif
int run_it(void) {
    static char *none[] = {"it", 0};
    its_main(1, none);
    return noted();
}
