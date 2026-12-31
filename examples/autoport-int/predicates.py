def is_valid(x: int, limit: int) -> bool:
    return x >= 0 and x <= limit


def safe_ratio(numerator: int, denominator: int) -> int:
    if numerator < 0 or denominator <= 0:
        return -1
    return numerator // denominator


def select_min(x: int, y: int) -> int:
    return x if x < y else y
