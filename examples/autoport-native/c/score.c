#include <stdint.h>
#include <stdbool.h>

int64_t score(int64_t x, int64_t y) {
    if (x < 0) { return y * 3; }
    int64_t result = x * 2;
    result += y;
    return result;
}
bool valid(int64_t x) {
    if (x < 0) { return false; }
    const int64_t half = x / 2;
    return half < 50;
}
