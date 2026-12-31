# Automatic porting (experimental)

BloodAnything has deterministic Python, TypeScript, JavaScript, Go, C, C++, Rust and C# frontends that lower conservative scalar subsets into Blood and run the same evidence workflow used for manual ports.
It does not use an LLM or learn expected answers from fixtures.

## One command

From a trusted project, with Python 3.10+ and the BloodAnything host on PATH:

```sh
# Read-only static preview: no imports, source execution or project writes.
blood-anything auto-port . math_core.py weighted_score

# Generate the port, record real legacy outcomes, build, gate, fuzz and audit.
blood-anything auto-port . math_core.py weighted_score --verify

# Apply explicitly, only after rechecking the evidence and application tests.
blood-anything auto-port . math_core.py weighted_score --apply --resume -- python3 check.py

# Exact guarded backup; refuses to overwrite intervening edits.
blood-anything rollback . math_core_py_weighted_score
```

The same frontend is bundled in CLI and MCP; source checkouts may also invoke
`python3 scripts/autoport.py . math_core.py weighted_score --bin /path/to/blood-anything`.
Set `BLOOD_ANYTHING_PYTHON` to choose the frontend interpreter.

## Project-wide discovery and verification

```sh
blood-anything auto-port-project .
blood-anything auto-port-project . --verify --limit 10
```

The project scan is read-only by default. It walks all eight supported language source files (excluding
build, generated, test and hidden directories), classifies top-level functions
as eligible, refused with a reason, or existing migration state, and returns
aggregate counts and bounded candidate rows. Scanning is capped at 500 files
and 1,000 functions and reports when that cap is reached. Batch verification is
explicit, sequential, limited to 1–100 new eligible units, skips existing
migration state, and reports each result and any partial failure. It never
edits legacy callers; apply a single staged port with `auto-port --apply --resume`
to avoid ambiguous multi-unit rollback and source hashes. MCP exposes the
same scan/batch through `auto_port_project` (`project_root`, `verify`, `limit`,
`iterations`).

## Supported profile: python-int32-v1

- A unique public, synchronous top-level Python definition, with one to six
  positional parameters annotated `int` and an `int` or `bool` return annotation.
- Pure integer constants, sequential local assignments and scalar augmented assignments, explicit comparisons,
  boolean combinations of comparisons, conditionals, conditional expressions in returns, and integer or boolean returns.
- Addition, subtraction, multiplication and unary integer signs only when
  interval analysis proves that **every intermediate** fits signed i64.
  Floor division is allowed only with a proven nonnegative numerator and
  positive divisor. Simple comparisons on early-return branches refine operand ranges, so guarded divisions can also be translated. Python's arbitrary-precision and negative floor semantics
  are not silently converted into wrapping arithmetic or truncating division.
- Inputs are exact Python ints in the signed 32-bit range. Range analysis
  includes a one-integer halo for the differential fuzzer's existing mutation.
- Fixed-size local lists/tuples of proven scalar expressions, constant positive or
  negative indices, and fixed-collection `len`. Collections are immutable SSA
  snapshots; arbitrary mutation, slicing, dynamic indices, and collection inputs
  or results are not supported.
- Statically bounded `for` loops over fixed lists/tuples or literal-argument
  `range` (up to 32 items per iterable and 1,024 lowered statements). Nested
  bounded loops are allowed. Loop bodies may update local scalars; branch
  writes to outer bindings, break/continue/return and loop else are refused.
- Unannotated direct local single-expression helper functions without captures,
  defaults, dynamic dispatch or nested calls are inlined with argument-specific
  range proofs. Global helper calls remain unsupported.
- `range` and `len` are accepted only when not statically shadowed; guarded apply
  additionally checks the current module binding against the corresponding
  trusted Python builtin. Runtime overrides fall back to the original body.
- All paths must return. Unbounded loops, general calls, mutation, global reads,
  decorators, methods, defaults, generics, exceptions, dynamic typing, I/O,
  unproven arithmetic are refused with a reason.

The preview outputs the generated source, source hash, input domain and
profile. Static range analysis proves representability within its model, **not**
functional equivalence or production safety.

## Project-wide guarded apply

```sh
blood-anything auto-port-project . --apply --limit 10 -- python3 check.py
```

Unlike `--verify`, explicit `--apply` changes the source files. It preflights a
complete bounded source inventory, selects whole files without splitting them
across the unit budget, rejects manual/stale state and active rollback backups,
and applies each eligible file transaction with its own real gate, fuzz, audit
and supplied verification command. A report lists applied files and units,
skipped groups, any failure, unattempted groups, and rollback anchors.

Atomicity is per-file: a failure stops subsequent changes but previously
successful files remain applied. Review and roll back their reported anchors
if necessary. Unsupported source is left untouched, and a truncated inventory
or missing verification command refuses apply. The limit is at most 100
eligible functions across the selected files; it is not a promise to migrate
an arbitrary entire codebase. MCP's `auto_port_project` accepts
`apply: true`, `limit`, and `verify_cmd`.

See the [mixed-language example](../examples/autoport-mixed/).

## Agent-facing capability and coverage reports

Every project preview exposes a structured `capabilities` contract with each
frontend's identifier, accepted extensions and signatures, runtime target,
proof bounds, modeled language features, limitations and supported modes.
Agents should consume this contract rather than guess whether a port can
be generated. A profile is a necessary condition, not a guarantee of
eligibility for a particular function.

The `coverage` section counts recognized source files by extension-based
language and reports manual-only extensions (including C/C++ headers, JSX/TSX, and CommonJS). These are not parsed or executed by the automatic
frontend and have advisory manual next actions. The 500-file inventory budget
includes these files; the walk also has a 2,000-directory cap. Candidate rows,
manual-only examples and the function inventory are bounded, with omission
and truncation indicators. Refused units and unsupported files are visible;
status `applied` describes selected supported units, never full arbitrary
codebase coverage. The planner advertises all eight profiles, the file
transaction tool and project recovery.

## Project recovery

```sh
blood-anything auto-port-recover .
blood-anything auto-port-recover . --apply
```

Preview discovers managed rollback anchors, validates the original bytes,
member identities and current source hashes, and reports ready backups,
conflicts and manual lifts. Apply requires an explicit flag. It refuses to
touch any source if one managed backup conflicts, and never restores manual
lift backups. It invokes the existing exact-byte rollback for each ready
file, stops on a late failure and reports completed and unattempted anchors.
The process is atomic per file, not across the whole project. If a source
already changed after cut-over, review the backup and reconcile edits
manually. MCP provides `auto_port_recover` with `preview` and `apply` modes.

## File-wide transaction

A file may contain several eligible functions. Applying them individually
changes the shared legacy source hash and invalidates the other pre-cut-over
receipts. Use a single file transaction instead:

```sh
blood-anything auto-port-file . math_core.py
blood-anything auto-port-file . math_core.py --apply -- python3 check.py
```

Preview lists eligible and refused functions without writing. Explicit apply
re-verifies every eligible function (resuming only byte-identical managed
ports), checks all audit/fuzz receipts together, composes guards against a
single original document, then replaces it once. Unsupported functions remain
untouched. The default limit is ten eligible functions; use `--limit` to raise
it up to 100. Exceeding the limit refuses the transaction rather than silently
applying a subset. Failed stages leave the original source unchanged and
retain staged evidence. Failed post-edit tests restore the original file
unless the verifier or another writer has changed it.

The result includes `rollback_anchor` and `unit_slugs`. Run
`blood-anything rollback . <rollback_anchor>` to restore the **entire file**,
not individual members. `plan` exposes the same anchor for all group members.
This is a file transaction, not a cross-file atomic migration. MCP exposes
the same workflow as `auto_port_file`, with mode `preview` or `apply` and
an explicit `verify_cmd` array for apply.

## TypeScript integer profile: `typescript-int32-v1`

Requires Node.js 22+ with type stripping and a Node ESM project. Supports ASCII
`.ts` or `.mts` modules consisting solely of named exported synchronous functions with
one to six explicit `number` parameters and `number` or `boolean` results.
Functions may use integer literals, arithmetic `+`, `-`, `*`, strict integer
comparisons, explicit boolean conditions, local `const` declarations with
inferred types and braced `if/else` with explicit semicolons on declarations
and returns. A restricted grammar rejects imports, effects, global references,
mutations, calls, loops, division, loose equality and implicit coercion.
Unsupported syntax anywhere in a file can cause the file to be refused.

The numeric proof bounds every intermediate to an exact JavaScript
safe integer, including the fuzzer halo, and rejects potential negative zero
(e.g. `-x` without a nonzero proof, or a product of possibly negative and
possibly zero operands). This intentionally refuses some valid arithmetic.
Guarded apply uses the generated synchronous Node Wasm wrapper, checks
`typeof`, integrality, signed-i32 bounds and negative zero, and retains the
original body for all other inputs. It does not implement browser, CommonJS,
general floating point or TypeScript type-system semantics.

```sh
blood-anything auto-port . score.ts weightedScore
blood-anything auto-port . score.ts weightedScore --verify
blood-anything auto-port . score.ts weightedScore --apply --resume -- node --experimental-strip-types check.mjs
blood-anything rollback . score_ts_weightedscore
```

The [TypeScript showcase](../examples/autoport-ts/) includes numerical and
boolean results plus signed-zero-sensitive fallback tests.

## JavaScript integer profile: `javascript-int32-v1`

The ESM JavaScript frontend shares TypeScript's restricted grammar and exact
safe-integer/negative-zero proofs. It accepts `.mjs` and `.js` source (the
latter only within an explicit in-project ESM package boundary), named
exported functions with one to six untyped positional parameters, and a single
consistently inferred integer or boolean result. Inference is static: it
does not learn from the test corpus or execute unknown source. Mixed results,
implicit truthiness, calls, coercive equality, and unsupported syntax are
refused. The Node synchronous Wasm guard retains the original behavior for
all non-integer, out-of-range and negative-zero inputs, including coercion
that may occur in the legacy function outside the guarded profile.

```sh
blood-anything auto-port . energy.mjs energyBudget --verify
blood-anything auto-port . energy.mjs energyBudget --apply --resume -- node check.mjs
blood-anything rollback . energy_mjs_energybudget
```

See the [JavaScript showcase](../examples/autoport-js/).
## Verify and guarded apply

Verify runs the actual CLI pipeline: analyze/register → deterministic boundary
and seeded inputs → record real legacy returns → bridge → generated port →
release gate → differential fuzz → audit. A successful report includes actual
gate/fuzz reports and a matching receipt fingerprint. It never approves an
empty corpus, failed compiler, partial fuzz run, divergence or stale receipt.

Apply requires at least 100 fuzz iterations and an explicit trusted post-edit
test command. It inserts a domain guard before the original body (after any
Python docstring). Exact in-profile numbers take the Blood ABI; out-of-profile
inputs use the original function. Python bool, int subclasses, floats and
larger ints are excluded from the Python profile; the TypeScript profile also
excludes negative zero and non-number values.
`BLOOD_ANYTHING_MODE=legacy` (or any mode other than blood) also uses the original
body. Application verification runs with blood mode enabled. Bridge import or
runtime errors surface instead of being silently swallowed.

Source changes revoke the ordinary pre-cut-over gate's freshness. A
rollback-compatible backup is written before source replacement. On test
failure or timeout the source is restored if it still matches the inserted
guard; intervening edits are preserved and the backup remains available.
A successful apply preserves the original body as a fallback. The generic
legacy-removal command (`lift`, including dry-run) refuses automatically
generated bounded-domain ports. The migration planner advertises the guarded
workflow instead; a signature-shaped candidate is only a preview hint, not a
static eligibility guarantee.

Only trusted project code and commands should be used. Verify imports the
legacy module and executes it, and apply executes the supplied command. Neither
is an OS sandbox. The project-scoped autoport lock serializes automatic runs,
not unrelated manual edits.

Resume requires the original source hash, automation marker and byte-identical
generated port. It does not overwrite an existing handwritten port or resume
a partially scaffolded package. Failures leave the legacy source unchanged and
staged migration files available for diagnosis. Inspect an abandoned lock,
failed evidence or partial package carefully before retrying manually.

## MCP

`auto_port` accepts `project_root`, `source_file`, `symbol`, optional `mode`
(preview, verify, apply), `resume`, `iterations` and, only for apply,
`verify_cmd` (nonempty argument array). It returns structured JSON and
reports refusal as an error. Calls can take several minutes in verify/apply;
keep the host running until completion. Preview is the default.

See [the original automatic showcase](../examples/autoport-int/) and
[`tests/test_autoport.py`](../tests/test_autoport.py) for offline regressions.
The pinned compiler-compatibility workflow exercises the full real
Python-to-Blood path, including cut-over, application checks and rollback.

## Compiled native integer profiles

| Language | Profile | Supported signature | Verification toolchain |
| --- | --- | --- | --- |
| Go | go-int32-v1 | Exported function with int64 arguments and int64/bool result | Go 1.18+ |
| C | c-int32-v1 | int64_t arguments and int64_t/bool result | GCC, Python |
| C++ | cpp-int32-v1 | int64_t arguments and int64_t/bool result | G++, Python |
| Rust | rust-int32-v1 | pub fn with i64 arguments and i64/bool result | rustc, edition 2021 |
| C# | csharp-int32-v1 | public static method in a public static class, long arguments and long/bool result | .NET 8 SDK |

These closed frontends accept one to six signed 64-bit arguments, all-path returns,
explicit braced branches, integer arithmetic, and Boolean comparisons/logic.
Typed scalar locals and straight-line rebinding are supported (Go `var`,
Rust `let`/`let mut`, C/C++ signed 64-bit or Boolean declarations, C#
`long`/`bool`). Division is accepted only for proven nonnegative numerators
and strictly positive divisors. Branch writes to outer bindings, implicit
Boolean conversions and unproven signed division remain refused.
The input domain is signed i32 with a one-integer fuzz halo. All intermediate
arithmetic must fit the modeled signed width; unsupported literals, imports,
complex types, preprocessing (except standard integer/Boolean headers),
effects, general calls, loops, globals, or runtime dependencies are refused.
Native preview does not invoke compilers.

```sh
blood-anything auto-port-project examples/autoport-native
# Run in a disposable copy because verify writes migration state:
blood-anything auto-port-project /path/to/copy --verify --limit 10
```

Verification compiles an exact isolated source-file snapshot, generates a
JSONL protocol driver, and registers an external oracle. The recorder and
fuzzer call the original compiled function. The Blood gate and audit bind
the generated native artifact and the source snapshot, driver and compiled
oracle inventory to the receipt. Modified, missing or undeclared oracle files invalidate the audit. Native oracle builds occur in a disposable directory outside the project tree, then copy a bounded inventory into migration state.
Compiler and runtime processes are trusted, not sandboxed. The Go and .NET
oracle builds disable dependency downloads; only standard libraries are used.

### Guarded native source integration

All five native profiles support explicit guarded cut-over for eligible source.
The plan's `native_integration` reports the generated library name, artifact
and directory; it does not pretend to understand every build system.

- Go requires a root `go.mod`, an ordinary package declaration, and cgo. The
  frontend inserts imports of the generated cgo packages; each package embeds
  link flags. Missing module context leaves the candidate verify-only.
- C/C++ insert the generated C ABI header and a checked scalar dispatch.
  Compile/link with the reported library path/name and configure a trusted
  runtime library search path.
- Rust inserts explicit native ABI declarations; link with the reported
  `-L native=...` directories and configure the runtime link/load path.
- C# inserts P/Invoke declarations using the reported library name; the host
  must configure its trusted native library resolution paths.

The original function body remains reachable for arguments outside the signed
i32 domain or when `BLOOD_ANYTHING_MODE=legacy` (or another non-Blood mode).
The generated guard checks thread registration, trap codes, output bounds
and scalar decoding. ABI failures fail explicitly rather than pretending a
successful Blood call occurred. C/C++ also restore the caller's errno.
Native host integration currently has an Ubuntu compiler-CI showcase. Other
platforms and build configurations need their own host tests.

```sh
# In a disposable copy of examples/autoport-native:
blood-anything auto-port-project . --verify --limit 10
blood-anything auto-port-file . c/score.c --apply -- python3 tests/check.py c
blood-anything auto-port-file . go/score.go --apply -- python3 tests/check.py go
blood-anything auto-port-recover . --apply
```

The explicit verification command owns the application's build and test
configuration. It must exercise the generated adapter in Blood mode; the
example also exercises legacy and out-of-domain fallback. The transaction
restores unchanged original bytes upon test or evidence failure, and refuses
to overwrite intervening source edits. No generic lift is allowed on these
bounded profiles. This is not arbitrary language or build-system translation.

The gate, generated adapters and differential oracles reject oversized or out-of-buffer ABI responses; rerun bridge and gate for existing ports to regenerate hardened wrappers. Native libraries and compilers are trusted code, not a sandbox.

## Build-agent integration contract

For each guarded file transaction, the trusted verification command receives
`BLOOD_ANYTHING_MODE=blood` and `BLOOD_ANYTHING_CUTOVER_CONTRACT` (the absolute
path of a temporary JSON file). The versioned contract identifies the file,
before/after source hashes, rollback anchor, current units, wrapper paths, exact
compiled artifact paths and native link/load metadata. Paths inside the contract
are relative to the project root. It is also included in the application result
as `verification_contract`. The transient file is removed after verification.
This lets an application build script select and link the current ports without
guessing unit slugs or library names.

The command remains responsible for the application's own build and tests.
Verification rejects source/evidence substitution, restores the guarded file
on failure, and terminates the verification process group on POSIX timeouts.
Windows terminates the directly spawned process; this is not a process sandbox.

The native showcase's fixture folder contains three small Python, TypeScript
and JavaScript functions. Copy them into the disposable project root, then
run one grouped project command across all eight language profiles:

```sh
cp tests/fixtures/scalar.{py,mts,mjs} .
blood-anything auto-port-project . --apply --limit 13 -- python3 tests/check.py
blood-anything auto-port-recover . --apply
```

The project transaction applies eight source files and thirteen eligible
functions sequentially, using one verification command that reads the current
file's contract. It is atomic per file and never claims unrestricted
whole-program equivalence.
