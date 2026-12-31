from pathlib import Path
from subprocess import run
from math_core import score, threshold

for x in (-2**31, -1, 0, 1, 2**31-1, 2**40, True, 0.5):
    for y in (-10, 0, 10, 2**40, False):
        assert score(x, y) == x * 2 + y
        assert threshold(x, y) == (x >= 0 and x <= y)
run(["node", str(Path(__file__).with_suffix(".mjs"))], check=True)
