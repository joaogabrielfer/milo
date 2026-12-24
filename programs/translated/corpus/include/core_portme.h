/* CoreMark on the C library of the corpus. */
#include "libc.h"
#define HAS_FLOAT 0
#define HAS_TIME_H 0
#define USE_CLOCK 0
#define HAS_STDIO 0
#define HAS_PRINTF 1
#define ee_printf printf
#define COMPILER_VERSION "clang"
#define COMPILER_FLAGS "-O2"
#define MEM_LOCATION "STATIC"
#define SEED_METHOD SEED_VOLATILE
#define MEM_METHOD MEM_STATIC
#define MULTITHREAD 1
#define USE_PTHREAD 0
#define USE_FORK 0
#define USE_SOCKET 0
#define MAIN_HAS_NOARGC 1
#define MAIN_HAS_NORETURN 0
#define TOTAL_DATA_SIZE 2000
#define PERFORMANCE_RUN 1
typedef int16_t ee_s16;
typedef uint16_t ee_u16;
typedef int32_t ee_s32;
typedef uint8_t ee_u8;
typedef uint32_t ee_u32, ee_ptr_int, CORE_TICKS;
typedef size_t ee_size_t;
typedef struct { ee_u8 portable_id; } core_portable;
#define align_mem(x) (void *)(4 + (((ee_ptr_int)(x) - 1) & ~3))
static const ee_u32 default_num_contexts = 1;
static void portable_init(core_portable *p, int *argc, char *argv[]) {}
static void portable_fini(core_portable *p) {}
static void start_time(void) {}
static void stop_time(void) {}
static CORE_TICKS get_time(void) { return 10; }
static ee_u32 time_in_secs(CORE_TICKS t) { return t; }
#define core_stop_parallel(x) 0
#define core_start_parallel(x) 0
