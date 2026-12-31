# Mixed-language automatic migration

Three original numeric functions, two Python native ports and one JavaScript
Wasm port. From a disposable copy with Node 22+, Python and the Blood compiler:

```sh
blood-anything auto-port-project .
blood-anything auto-port-project . --apply --limit 3 -- python3 check.py
blood-anything rollback . filter_mjs_isallowed
blood-anything rollback . math_core_py_score
```

The command stages real evidence and executes the same mixed-language
application check for each file transaction. The result gives every applied
file's rollback anchor. If a later file fails, earlier successful file
transactions remain applied and can be rolled back explicitly.
