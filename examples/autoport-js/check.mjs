import assert from "node:assert/strict";
import { energyBudget, fitsBudget } from "./energy.mjs";
const values = [-2147483648, -9, -1, 0, 1, 9, 2147483647, -0, 2.5,
    2147483648, 2 ** 53, NaN, Infinity, -Infinity, true, "2", null, undefined];
for (const current of values) {
    for (const refill of values) {
        const next = current + refill * 4;
        assert.ok(Object.is(energyBudget(current, refill), next < 0 ? 0 : next));
        assert.ok(Object.is(fitsBudget(current, refill), current >= 0 && refill >= current));
    }
}
console.log("JavaScript exact result and legacy fallback parity passed.");
