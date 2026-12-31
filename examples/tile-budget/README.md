# Tile budget: C → Blood, incrementally

A small original command-line application for calculating remaining tile-memory
capacity, including invalid budgets, integer boundaries and batch input.
The C CLI retains parsing, formatting, and its public interface; only
`remaining_tiles` is replaced by a Blood implementation through the native ABI.

## Reproduce

From the repository root, with the Blood v0.0.26 toolchain, Clang/LLD, a C
compiler, Python 3 and Rust installed:

```sh
cargo build --release --locked --bin blood-anything
python3 examples/tile-budget/verify.py
```

Use `--legacy-only` for an offline C-only smoke test, or `--bin PATH` to
select an already built harness. The full verification works in a disposable
project and does not overwrite the checked-in fixtures.

The script compiles the C CLI, registers the explicit JSONL oracle contract,
records 12 inputs, generates the Blood bridge, installs the original Blood
port, runs the release gate and audit, fuzzes 100 inputs, manually links the
C caller against the generated library, then compares both variants' budget,
batch and oracle output.

This is a manual native C adapter, not automatic C source translation or
automatic cut-over. The procedure tests observable parity, not a proof of
equivalence over every possible input. No speedup is claimed.
