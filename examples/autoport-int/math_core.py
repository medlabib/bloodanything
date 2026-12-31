def weighted_score(x: int, y: int) -> int:
    """Score two signed values without changing the legacy interface."""
    score = x * y + x
    if score < 0:
        return -score
    return score


def legacy_label(value):
    return f"score: {value}"
