package scoring

func Score(x, y int64) int64 {
    if x < 0 {
        return y * 3
    }
    return x * 2 + y
}

func IsValid(x, y int64) bool {
    return x >= 0 && x <= y
}
