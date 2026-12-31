"""End-to-end parity across in-profile and out-of-profile Python integers."""
import os
from math_core import weighted_score, legacy_label

for a, b in [(0, 0), (-5, 3), (7, -9), (-2**31, 2**31 - 1),
             (2**31 - 1, -2**31), (2**100, 2**100), (True, 3), (2.5, 4)]:
    expected = abs(a * b + a)
    result = weighted_score(a, b)
    assert result == expected and type(result) is type(expected), (a, b, result, expected)
assert legacy_label(42) == "score: 42"
if os.environ.get("BLOOD_ANYTHING_MODE") == "blood":
    assert weighted_score.__doc__ == "Score two signed values without changing the legacy interface."
print("application parity passed")

from predicates import is_valid, safe_ratio, select_min

for x, y in [(0, 0), (5, 4), (4, 5), (-2**31, 2**31-1), (2**31-1, 1),
             (2**90, 2**91), (True, False)]:
    assert is_valid(x, y) is (0 <= x <= y)
    assert safe_ratio(x, y) == (x // y if x >= 0 and y > 0 else -1)
    assert select_min(x, y) == (x if x < y else y)

import static_flow
for x, y in [(0, 0), (3, -5), (-2**31, 2**31 - 1), (2**80, 2**81), (True, 4)]:
    assert static_flow.weighted_loop(x, y) == x + 10 * y
    assert static_flow.collection_snapshot(x, y) == 3 * (x + y) + 3
    assert static_flow.local_helper(x, y) == 2 * (x + y)
    assert static_flow.nested_loop(x, y) == x + 21 * y

# A runtime global override must take the legacy path even after guarded apply.
static_flow.range = lambda *args: (5,)
assert static_flow.weighted_loop(2, 3) == 17
del static_flow.range
