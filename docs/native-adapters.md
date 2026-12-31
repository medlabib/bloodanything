# Native adapter contracts (experimental)

Python, TypeScript, JavaScript and Go have built-in source analyzers. Rust, C, C++ and C# can now use the explicit native adapter path: choose **one pure, stateless function**, declare its contract, and supply a trusted executable that invokes the actual legacy implementation. Go can also use this path for dynamic fuzzing and measurement. Automatic AST discovery, instrumentation, and source cut-over are **not** implemented for these additional languages.

## Register, record, bridge

Create a JSON contract, using `UnitConfig` fields. Example:

```json
{
  "unit_id": "src/math.c::clamp",
  "slug": "src_math_c_clamp",
  "lang": "c",
  "source_file": "src/math.c",
  "symbol": "clamp",
  "target": "native",
  "functions": [{
    "name": "clamp", "start_line": 1, "end_line": 4,
    "params": [{"name":"x","source_type":"int64_t","blood_type":"i64"}],
    "return_source_type":"int64_t", "return_blood_type":"i64",
    "is_async":false, "is_method":false, "class_name":null,
    "detected_effects":[], "can_throw":false
  }],
  "detected_effects": [], "legacy_loc": 4,
  "bridge_artifact": null, "wrapper_file": null, "is_stateful": false,
  "oracle_cmd": ["./build/legacy-oracle"]
}
```

`lang` accepts `rust`, `c`, `cpp`, `csharp`, or `go`. The executable is run inside the project root with the environment variable `BA_FUNCTION` naming the selected function. The adapter must read one UTF-8 JSON argument array per stdin line, invoke the real function, and flush exactly one response line:

- Return: `{"status":"return","v":42}`
- Throw: `{"status":"throw","t":"RangeError","m":"out of range"}`

Use the canonical JSON markers documented in the architecture guide where needed. Only pure functions with no externally observable mutation/effects are appropriate for this protocol. Do not use mock results or hardcoded fixture answers. The user is responsible for compiling and inspecting the oracle, validating inputs, and running trusted commands. No sandbox is provided.

```sh
blood-anything register-adapter . contract.json
blood-anything record . src_math_c_clamp --inputs inputs.jsonl
blood-anything bridge . src_math_c_clamp
# Implement the generated port.blood, then:
blood-anything gate . src_math_c_clamp --release
blood-anything fuzz . src_math_c_clamp --iterations 100 --shrink
blood-anything bench . src_math_c_clamp
```

Inputs are JSONL objects, such as `{"fn":"clamp","args":[42]}`. Recording invokes the legacy oracle and captures actual outcomes. A generated C host header provides the native ABI for C/C++ callers, Rust FFI declarations or C# P/Invoke integration. The compiler also emits its own header when building the package. The adapter does not generate bindings or replace source automatically. Re-gate any change to the port or bridge. Benchmark scopes involving IPC must not be represented as in-process language speedups.

MCP provides `register_adapter` (contract object), `record` (`inputs_jsonl` project-relative path), and the existing bridge/gate/fuzz/bench tools. The agent can inspect status with `plan`.
