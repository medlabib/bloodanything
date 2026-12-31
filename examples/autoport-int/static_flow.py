"""Original, bounded pure Python examples for P13."""


def weighted_loop(x: int, y: int) -> int:
    total = x
    for i in range(1, 5):
        total += i * y
    return total


def collection_snapshot(x: int, y: int) -> int:
    values = [x, y, x + y]
    x = 0
    total = values[-1]
    for v in values:
        total += v
    return total + len(values)


def local_helper(x: int, y: int) -> int:
    def twice(v):
        return v * 2
    return twice(x) + twice(y)


def nested_loop(x: int, y: int) -> int:
    total = x
    for a in (1, 2):
        for b in (3, 4):
            total += a * b * y
    return total
