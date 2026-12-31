#include <stdint.h>
#include <stdbool.h>

int64_t score(int64_t x, int64_t y) {
    if (x < 0) { return y * 3; }
    return x * 2 + y;
}
bool valid(int64_t x) {
    return x >= 0 && x < 100;
}
