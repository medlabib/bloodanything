# Automatic Python → Blood showcase

An original arithmetic example that needs no handwritten Blood port, contract,
oracle or fixture outputs. With Blood v0.0.26, Clang/LLD and the Rust host
installed, copy the directory to a disposable project, then run:

```sh
blood-anything auto-port . math_core.py weighted_score
blood-anything auto-port . math_core.py weighted_score --apply -- python3 check.py
blood-anything rollback . math_core_py_weighted_score
```

The generated port migrates multiplication, addition, a local binding, a
conditional and negation. The application checks in-domain values, boundary
values, bool, large Python integers and floats, plus preservation of the
docstring and a sibling function. The rollback restores the original bytes.

The project-wide CI also stages `is_valid`, `safe_ratio` and `select_min` automatically, covering boolean results, branch-proven division and conditional return expressions.
