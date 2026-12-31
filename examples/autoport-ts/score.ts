// Numeric core with deliberately small and exactly representable operations.
export function weightedScore(x: number, y: number): number {
    const weighted = x * 3 + y * 2;
    if (weighted < 0) {
        return 0;
    }
    return weighted + 7;
}

export function isValid(x: number, y: number): boolean {
    return x >= 0 && y > 0 && x <= y;
}

export function absoluteCount(x: number): number {
    if (x < 0) {
        return -x;
    }
    return x;
}
