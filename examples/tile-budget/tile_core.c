#include <stdint.h>

/* Remaining whole tiles in a memory budget. Invalid budgets return -1. */
int64_t remaining_tiles(int64_t capacity, int64_t used, int64_t tile_bytes) {
    if (capacity < 0 || used < 0 || used > capacity || tile_bytes <= 0) return -1;
    return (capacity - used) / tile_bytes;
}
