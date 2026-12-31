/* An original tile-memory budget utility. The same CLI can call C or Blood. */
#include <ctype.h>
#include <errno.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef USE_BLOOD
#include "ba_tile_core_c_remaining_tiles_host.h"
#else
int64_t remaining_tiles(int64_t, int64_t, int64_t);
#endif

static const char *skip(const char *p) {
    while (isspace((unsigned char)*p)) ++p;
    return p;
}

static int number(const char **p, int64_t *v) {
    char *end;
    const char *start = skip(*p);
    errno = 0;
    intmax_t n = strtoimax(start, &end, 10);
    if (end == start || errno == ERANGE || n < INT64_MIN || n > INT64_MAX) return 0;
    *p = end; *v = (int64_t)n; return 1;
}

static int parse_args(const char *p, int64_t vals[3], int json) {
    p = skip(p);
    if (json && *p++ != '[') return 0;
    for (int i = 0; i < 3; ++i) {
        if (!number(&p, &vals[i])) return 0;
        p = skip(p);
        if (i < 2 && *p++ != ',') return 0;
    }
    if (json && *p++ != ']') return 0;
    return *skip(p) == '\0';
}

static int dispatch(const int64_t a[3], int64_t *out) {
#ifdef USE_BLOOD
    const char *name = "remaining_tiles";
    char args[128], value[128];
    uint32_t length = 0;
    int size = snprintf(args, sizeof args, "[%" PRId64 ",%" PRId64 ",%" PRId64 "]", a[0], a[1], a[2]);
    if (size < 0 || (size_t)size >= sizeof args) return 0;
    int32_t rc = ba_tile_core_c_remaining_tiles_call((const uint8_t *)name, strlen(name),
        (const uint8_t *)args, (size_t)size, (uint8_t *)value, sizeof value - 1, &length);
    if (blood_last_trap_code() != 0 || rc != 0 || length >= sizeof value) return 0;
    value[length] = '\0';
    const char *p = value;
    return number(&p, out) && *skip(p) == '\0';
#else
    *out = remaining_tiles(a[0], a[1], a[2]);
    return 1;
#endif
}

static int emit(const int64_t a[3], int oracle) {
    int64_t value;
    if (!dispatch(a, &value)) {
        fputs("bridge failed\n", stderr);
        return 1;
    }
    if (oracle) printf("{\"status\":\"return\",\"v\":%" PRId64 "}\n", value);
    else if (value < 0) puts("{\"ok\":false,\"error\":\"invalid budget\"}");
    else printf("{\"ok\":true,\"remaining_tiles\":%" PRId64 ",\"remaining_bytes\":%" PRId64 "}\n", value, a[0] - a[1]);
    fflush(stdout);
    return 0;
}

static int run(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--version") == 0) { puts("tilebudget 1.0"); return 0; }
    if (argc == 5 && strcmp(argv[1], "--budget") == 0) {
        int64_t a[3];
        for (int i = 0; i < 3; ++i) {
            const char *p = argv[i + 2];
            if (!number(&p, &a[i]) || *skip(p)) return 2;
        }
        return emit(a, 0);
    }
    if (argc == 2 && (!strcmp(argv[1], "--batch") || !strcmp(argv[1], "--oracle"))) {
        int oracle = !strcmp(argv[1], "--oracle");
        char line[1024];
        while (fgets(line, sizeof line, stdin)) {
            int64_t a[3];
            if (!strchr(line, '\n') && !feof(stdin)) { fputs("line too long\n", stderr); return 2; }
            if (!parse_args(line, a, oracle)) {
                if (oracle) puts("{\"status\":\"throw\",\"t\":\"ArgumentError\",\"m\":\"expected three i64 integers\"}");
                else puts("{\"ok\":false,\"error\":\"invalid input\"}");
                fflush(stdout); continue;
            }
            if (emit(a, oracle)) return 1;
        }
        return ferror(stdin) ? 1 : 0;
    }
    fputs("usage: tilebudget --budget CAPACITY USED TILE_BYTES | --batch | --version\n", stderr);
    return 2;
}

int main(int argc, char **argv) {
#ifdef USE_BLOOD
    if (blood_thread_enter() != 0) { fputs("Blood thread registration failed\n", stderr); return 1; }
#endif
    int status = run(argc, argv);
#ifdef USE_BLOOD
    blood_thread_leave();
#endif
    return status;
}
