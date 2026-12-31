pub fn score(x: i64, y: i64) -> i64 {
    if x < 0 { return y * 3; }
    let mut result: i64 = x * 2;
    result += y;
    return result;
}
pub fn valid(x: i64) -> bool {
    if x < 0 { return false; }
    let half: i64 = x / 2;
    return half < 50;
}
