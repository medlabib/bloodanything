public static class Core {
    public static long Score(long x, long y) {
        if (x < 0) { return y * 3; }
        return x * 2 + y;
    }
    public static bool Valid(long x) {
        return x >= 0 && x < 100;
    }
}
