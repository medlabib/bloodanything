package scoring

func Score(x, y int64) int64 {
    if x < 0 {
        return y * 3
    }
    var result int64 = x * 2
    result += y
    return result
}

func IsValid(x, y int64) bool {
    if x < 0 {
        return false
    }
    var half int64 = x / 2
    return half >= 0 && x <= y
}
