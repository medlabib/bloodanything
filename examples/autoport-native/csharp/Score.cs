public static class Core {
    public static long Score(long x, long y) {
        if (x < 0) { return y * 3; }
        long result = x * 2;
        result += y;
        return result;
    }
    public static bool Valid(long x) {
        if (x < 0) { return false; }
        long half = x / 2;
        return half < 50;
    }
}
