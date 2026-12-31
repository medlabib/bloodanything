import assert from "node:assert/strict";
import { weightedScore, isValid, absoluteCount } from "./score.ts";

const values = [-2147483648, -9, -1, 0, 1, 9, 2147483647, -0, 2.5,
    2147483648, 2 ** 53, -(2 ** 31), NaN, Infinity, -Infinity, true, "2", null, undefined];
for (const x of values) {
    for (const y of values) {
        const weighted = x * 3 + y * 2;
        assert.ok(Object.is(weightedScore(x, y), weighted < 0 ? 0 : weighted + 7));
        assert.ok(Object.is(isValid(x, y), x >= 0 && y > 0 && x <= y));
    }
    assert.ok(Object.is(absoluteCount(x), x < 0 ? -x : x));
}
console.log("TypeScript numeric, signed-zero and legacy-fallback parity passed.");
