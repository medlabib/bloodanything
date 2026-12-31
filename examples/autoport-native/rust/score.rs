pub fn score(x: i64, y: i64) -> i64 {
    if x < 0 { return y * 3; }
    return x * 2 + y;
}
pub fn valid(x: i64) -> bool {
    return x >= 0 && x < 100;
}
