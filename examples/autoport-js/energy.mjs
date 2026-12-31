// Original deterministic gameplay-style counters, no external dependencies.
export function energyBudget(current, refill) {
    const next = current + refill * 4;
    if (next < 0) {
        return 0;
    }
    return next;
}
export function fitsBudget(cost, available) {
    return cost >= 0 && available >= cost;
}
