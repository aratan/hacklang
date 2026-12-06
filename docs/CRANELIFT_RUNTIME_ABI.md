# Cranelift runtime ABI

Status: **The standalone Rust runtime and C ABI cover scalar values, UTF-8 strings, value-copy arrays/maps and execution-context budgets. Cranelift function lowering supports homogeneous Number/Bool arrays, immutable UTF-8 strings and homogeneous maps with Number/Bool/String values in local function bindings. Arrays support creation, value-copy assignment, length and numeric indexing; strings support creation, immutable handle copies, Unicode-scalar length and character indexing; maps support literal creation, value-copy assignment, length, lookup by Number/Bool/String keys and indexed mutation through the existing `map_set` helper. Arrays now also lower indexed mutation through `array_set`. All use `FunctionActivationPlan` frame slots and sticky runtime-error recording through the hidden context pointer. Array-function integration passed push CI #1938 and pull_request CI #1939 at HEAD `acb363e7bc382d0092d39c29a52d34f941e948de`. The string-function integration test passed both push CI #1955 and pull_request CI #1956 at HEAD `b7d0ddbdef4d01ed3689905a1b77aace2037bbe7`. Map read integration passed pull_request CI #1983 at HEAD `beaafb72d658786f11ffbb3515a47297e05ffecd`. Indexed mutation and interpreter differential assertions passed the runtime integration step; full push CI #2008 and pull_request CI #2009 both completed successfully at HEAD `6ecada0b932bf5cc07c8eed42110390e45f2b77c`. Aggregate returns now use a hidden caller-owned `HlCraneliftValue*` out-slot after the runtime context; arrays/maps are returned by value-copy and strings by immutable handle copy. Aggregate parameters for direct statically resolved calls are implemented and covered by the differential test added on 2026-12-06; aggregate closure captures remain unsupported. The module-entrypoint aggregate-parameter test passed in CI run #47670301267 (commit `3483117efb8e293bd285de35e4dd02c97ccdea14`), including array/map copy isolation and UTF-8 string indexing.**

The C backend remains the product backend. The Cranelift object emitters remain isolated from `hl run` and `hl build`.

## Verified semantic facts

### Rust interpreter

- Values are Number, Bool, String, Array, Map and Function.
- Truth conversion: Bool uses its value; Number is false only at zero; String is false only when empty; Array, Map and Function are true.
- Function values retain an environment identity. Calls evaluate the callee first, root it during argument evaluation, evaluate arguments in source order, root each temporary, validate callability and arity, then enter an environment parented by the captured environment.
- Evaluation limits default to depth 256, 1,000,000 evaluation steps and 30,000 ms.
- The mark-and-sweep collector reclaims environment frames. Rust owns the Value allocations; tracing follows captured environments and nested arrays/maps, plus current and temporary roots.

### Existing C native runtime

- Its internal tagged value distinguishes Number, Bool, String, Array, Map and Closure. Strings carry a byte length and may contain embedded NUL bytes.
- Activation frames have slots with explicit initialized flags. Active frames and protected temporary values are registered as roots.
- Closures reference shared cells; cells and closures are traced through the root registry. The collector sweeps unmarked cells and closures.
- Arrays/maps and their backing storage are allocated in arena lanes. Aggregate clone recursively copies strings, arrays and maps; closure values preserve closure identity.
- Arena allocation checks size overflow and a configurable memory budget.
- C runtime structs and static helpers are implementation details, not a Cranelift ABI. Do not copy their layout into Rust.

## Implemented value and runtime ABI

Implementation:
- Rust implementation: `src/cranelift_runtime_value.rs`
- Public C declarations: `include/hacklang_cranelift_runtime.h`
- Standalone shared runtime crate: `runtime/cranelift/`
- C ABI smoke test: `tests/cranelift_runtime_abi_layout.c`

Contract:
- `#[repr(C)] HlCraneliftValue`: 16 bytes, 8-byte alignment; tag offset 0, reserved flags offset 4, payload offset 8.
- Tags: Number = 1 (IEEE-754 f64 bits), Bool = 2 (payload exactly 0 or 1), String = 3, Array = 4 and Map = 5 (one-based context-local handles). Reserved flags must be zero.
- Status codes distinguish success, null pointers, unsupported tags, malformed values, division by zero, allocation failure, invalid limits, exhausted step/heap budgets, invalid UTF-8/indices, out-of-bounds access, missing map keys and undersized diagnostic buffers.
- Division by zero returns an explicit error and leaves the output unchanged, matching the interpreter and native C backend.
- An opaque context can be created/destroyed, consumes a configured evaluation-step budget and owns strings, arrays and maps through stable context-local handles. Payload bytes and per-handle descriptors/slots are charged against the configured byte budget (allocator capacity/fragmentation overhead is not charged); diagnostic retrieval is caller-buffer based and failure-atomic.
- Strings preserve embedded NUL bytes, reject invalid UTF-8, compare by byte content, expose Unicode-scalar length/indexing (matching Rust chars().count()/nth()) and can be copied into caller-owned buffers.
- Arrays are heterogeneous over Number/Bool/String/Array/Map, support creation, deep clone, length, truthiness, get, set and recursive equality. Construction, retrieval and assignment deep-clone nested aggregates to preserve the interpreter's Vec<Value> copy semantics.
- Maps preserve ordered key/value entries and duplicate keys, support creation, deep clone, length, truthiness, get, set/update and recursive equality. Lookup returns the first matching key; assignment updates the first match or appends a new pair, matching the interpreter's ordered Vec semantics.
- Exported helpers cover context creation/destruction, step-budget accounting, sticky generated-function error recording, diagnostic retrieval, string creation/truthiness/equality/copy/length/indexing, array creation/deep clone/length/truthiness/get/set/recursive equality, map creation/deep clone/length/truthiness/get/set/recursive equality, scalar truthiness/equality and Number add/subtract/multiply/divide.
- Context, string, array and map construction/copy/index operations may allocate host memory but never trigger collection. No helper retains borrowed input pointers or requires GC roots. Output slots are written only after validation/allocation succeeds.
- Rust compile-time assertions and tests pin value/map-entry layout, scalar semantics, nested aggregate copy behavior, malformed values and failure atomicity.
- C static assertions independently pin the value and map-entry layouts. CI builds the cdylib, links a C caller against it and executes the smoke test.

This ABI covers Number/Bool, context lifecycle/diagnostics, immutable UTF-8 strings, value-copy arrays and ordered maps. Escaping closures, function values in the standalone runtime ABI, GC roots and full language-level aggregate integration remain undefined. The separate `src/cranelift_functions.rs` lowering supports the implemented non-escaping closure/function subset; this runtime ABI work does not replace or reimplement it. Function symbols `hl_fn_N` use an experimental internal ABI: a hidden `HlCraneliftContext*` is the first argument, followed by shared capture-cell pointers and then user parameters. Direct calls forward the same context pointer before captures and arguments, preserving independent activation frames and the existing shared capture-cell model. Scalar-only function objects do not import the aggregate runtime helpers and retain the null-context test path. Functions using local arrays, strings or maps import the existing standalone helpers and pass the same hidden context through direct and recursive calls. Local aggregate bindings store the 16-byte `HlCraneliftValue` in frame slots selected by `FunctionActivationPlan`. Functions returning an aggregate receive a hidden out-slot immediately after `HlCraneliftContext*`; direct calls allocate that slot, forward it, and treat it as the returned typed value. Reading an array/map into another binding calls its runtime clone helper; strings are immutable, so copying a binding reuses its context-owned handle. `len(array/map)` and indexed access call the corresponding existing helpers; string indexing is defined over Unicode scalar values. Map literals initially require literal Number/Bool/String keys and homogeneous literal Number/Bool/String values. Ordered maps preserve duplicate entries and lookup/update target the first matching key. `IndexAssign` now calls `array_set` or `map_set` for supported local aggregates; strings remain immutable. Every helper status is recorded through `hl_cranelift_context_record_error`; the caller retrieves the first failure with `hl_cranelift_context_last_error`. Arrays, strings and maps can now be passed as direct function parameters: the parameter type is inferred from statically resolved call sites, aggregate arguments cross the internal ABI as pointers to the 16-byte `HlCraneliftValue`, and the callee materializes them in `FunctionActivationPlan` frame slots. Arrays/maps are cloned into the callee activation to preserve value-copy semantics; immutable strings reuse their context-owned handle. Bool parameters use an `i8` ABI value. Aggregate parameters captured by closures remain unsupported. Aggregate returns use the hidden caller-owned out-slot described above. Arrays/maps support indexed assignment; strings remain immutable. The generated standalone HIR objects call the Number add helper, context step-budget helper and aggregate helpers. The HIR integration test executes objects emitted by `emit_array_length_object`, `emit_string_length_object` and `emit_array_index_object` themselves (not forwarding stubs), linked against the standalone runtime. Array-index integration covers both a literal index and a computed arithmetic index (`2 - 1`) against the same `hl_cranelift_array_get` helper. It checks: a two-item Number/Bool array returns length 2; an empty array returns 0; the string `aé🙂` returns Unicode-scalar length 3 (not UTF-8 byte length 7); a null runtime context returns `HL_RUNTIME_NULL_POINTER` unchanged and leaves the caller's output slot untouched. The C client exercises context diagnostics. CI push #1895 and pull_request #1896 passed for HEAD `1a9251d813bb051b167090b8a56c291b269f02e5`.

## Helper manifest and remaining proposals

`src/cranelift_runtime.rs` is the central helper manifest. It records exact scalar, string, array, map and context signatures and marks them implemented in the standalone runtime. Map and array helpers allocate within the context byte budget but do not collect; their handles remain valid until context destruction.

The manifest deliberately leaves undecided:
- representations and handles for managed values;
- managed heap lifetime and collection;
- target-specific ABI support beyond the currently asserted 64-bit layout;
- calling conventions for generated helper calls;
- diagnostic storage and propagation for allocating helpers.

## Rooting and failure rules

1. Any helper that may allocate or collect must declare its root effects.
2. Generated code must keep inputs live across calls according to the helper's root contract; output storage must be registered before a potentially collecting call.
3. Helpers must leave output parameters unchanged on failure unless their contract explicitly states otherwise.
4. Unsupported values and operations must return an error status; never synthesize zero or silently discard an error.
5. No closure may escape an activation until heap-backed cells, closure lifetime, root registration and collection interactions have been implemented and tested.

## Gates

- [x] Define scalar Number/Bool C-compatible layout and Rust layout assertions.
- [x] Add public C declarations and independent C layout/signature assertions.
- [x] Implement scalar truthiness, equality and arithmetic helpers with status codes.
- [x] Package helpers as a standalone Rust shared library.
- [x] Link and execute a C ABI smoke test against the shared library in CI.
- [x] Link and execute a generated Cranelift object against the runtime in Linux x86_64 CI (run #1696, HEAD `df92c82033ae47783fcedd2eccdc96db6d35aeec`).
- [x] Validate the generated-object call to the context step helper in Linux x86_64 CI (run #1724, HEAD `e47343885e93d4054837ee388b3c683d2cec114c`).
- [x] Add an opaque context, evaluation-step budget and bounded diagnostic transport.
- [x] Add a context byte budget for string payloads and per-handle descriptors.
- [x] Validate execution of actual HIR-generated array/string length and literal-array indexing objects against the standalone runtime in Linux x86_64 CI (including out-of-bounds error propagation and output preservation; covered by the runtime-linked aggregate tests and CI on the integrated Cranelift runtime).
- [x] Thread a hidden runtime-context pointer through generated function signatures and forward it across direct calls.
- [x] Add a sticky context-error recorder so generated functions can report helper failures without changing the current scalar return ABI.
- [x] Execute generated functions using local Number/Bool arrays against the standalone runtime: creation, copy assignment, length, computed indexing, Bool conditions, direct-call context forwarding, independent repeated activations and sticky out-of-bounds diagnostics (push #1938 and pull_request #1939 passed at HEAD `acb363e`).
- [x] Execute generated functions using local UTF-8 strings against the standalone runtime: creation, immutable binding copies, Unicode-scalar length/indexing and context forwarding (push #1955 and pull_request #1956 passed at HEAD `b7d0ddb`).
- [x] Execute generated functions using local maps against the standalone runtime: Number/Bool/String values, string keys, value-copy assignment, duplicate-key first-match lookup, length, direct-call context forwarding and sticky missing-key diagnostics (push #1982 and pull_request #1983 passed).
- [x] Differentially compare the currently supported function-local array, UTF-8 string and map operations against `evaluador::Evaluator`, including array/map copy mutation and duplicate-key first-match behavior (runtime integration step passed in push #2008 and pull_request #2009).
- [x] Execute functions returning arrays, maps and strings through the hidden caller-owned out-slot and consume their returned handles in the caller (runtime integration step passed in push CI #2042; later full module-entrypoint CI also passed at HEAD `3483117efb8e293bd285de35e4dd02c97ccdea14`).
- [x] Execute direct function calls with array, map and string parameters, verifying module-call-site type inference, 16-byte value transport, activation-slot materialization, array/map value-copy isolation and UTF-8 string indexing (integration and interpreter differential tests passed in CI run #47670301267 at HEAD `3483117efb8e293bd285de35e4dd02c97ccdea14`).
- [x] Execute generated array/map `IndexAssign` against the standalone runtime, proving value-copy isolation and first-match map updates, with interpreter differential results (runtime integration step passed in push #2008 and pull_request #2009).
- [x] Keep explicit runtime export checks for `string_new`, `string_len` and `string_index` in CI (`.github/workflows/rust.yml`; verified on push CI #2046 and pull_request CI #2047 at HEAD `56cc80b8a4366d8d071dc15b8973c3f3dd83295a`).
- [x] Add context-owned UTF-8 strings with byte-budget enforcement and C ABI tests.
- [x] Add heterogeneous value-copy arrays with nested deep clone, indexed get/set, recursive equality and byte-budget enforcement.
- [x] Add ordered maps with deep-copy semantics, recursive key equality, first-match lookup/update, insertion and byte-budget enforcement.
- [x] Add program-level differential tests for duplicate map keys and every currently supported array/map key/value family; nested aggregate literals outside the supported subset are explicitly rejected and tested.
- [x] Add repeated array/map allocation stress, heap-budget exhaustion, atomic rollback, clone-depth and output-size/recursion-limit tests; retain the helper-manifest root-effect assertions before any escaping-closure work.
- [ ] Define the standalone runtime ABI for escaping closures and managed function values; retain the existing non-escaping closure lowering in `src/cranelift_functions.rs`.

Do not change memory planning, ownership or escape analysis as part of this phase. Do not connect this runtime to the normal `hl run` path or make it the default for `hl build` until generated code, linking, error paths and semantic parity are validated. The opt-in `hl cranelift-run` command is an experimental Linux x86_64 runner only: it executes native code in the `hl` host process and does not produce a standalone executable per source program.


## Module entrypoint (experimental)

The isolated module-object lowering now exports:

```c
double hl_entry(HlCraneliftContext *context);
```

The entrypoint shares the function object's runtime context and imported helper set. Module-scope bindings for arrays, ordered maps and immutable UTF-8 strings are materialized in stable entrypoint stack slots. Aggregate assignment and indexed writes reuse the existing clone and `array_set`/`map_set` helpers; this does not add a second collection runtime or change memory planning, ownership, escape analysis, or closure lowering.

Runtime-helper import detection must inspect both `Program.statements` and function bodies: top-level aggregate expressions execute inside `hl_entry`, not inside a generated function. This is covered by the module-aggregate integration test, which links the emitted object against the standalone runtime and compares its result with the interpreter.

The experimental entrypoint now lowers `print`, `io_read_line`, `fs_read`, and `fs_write` through the standalone runtime. These builtins reuse the shared Rust standard-library contract modules used by the interpreter; they do not create a second set of permission, line-reading, path, size, or exclusive-write rules. Cranelift remains experimental and is not connected to `hl build`. The C backend remains the product backend until the full HIR, runtime, linking and no-C toolchain gates pass.


## Output buffer ABI (implemented and lowered)

The standalone runtime exports `hl_cranelift_print(context, value)`, `hl_cranelift_context_output_copy(context, out_bytes, capacity, out_length)` and `hl_cranelift_context_output_clear(context)`. Output is buffered per execution context and capped at 1 MiB. `print` formats Number with Rust's default `f64` display, Bool as `true`/`false`, String as its exact UTF-8 bytes, and arrays/maps using the same compact derived-Debug representation as `Evaluator::eval_print` (including nested `Number(...)`, `Bool(...)`, `String(...)`, `Array([...])`, and `Map([...])` values), followed by one LF byte. Embedded NUL bytes in top-level strings are preserved; aggregate strings use Rust Debug escaping. Recursive aggregate formatting rejects nesting deeper than 256 and output exceeding the per-context limit. The C header and runtime-helper manifest now declare these symbols, and the C ABI smoke test exercises scalar/string output, byte-exact extraction and clearing. HIR `StmtKind::Print` is now routed through a lowering callback in `cranelift_control`; the module/function emitter packages scalar values into the 16-byte ABI representation and forwards aggregate handles to the same runtime helper. Module-entrypoint tests execute number, bool, UTF-8 string, array and map prints and check captured bytes against the interpreter's observable formatting. Runtime unit tests cover nested arrays/maps and exact Debug-compatible output. The aggregate formatter is bounded to 256 levels and the existing 1 MiB output budget.



## Experimental native CLI path

`hl cranelift-run <program.hl>` is an opt-in Linux x86_64 execution path:

1. Parse and type-check the source, lower it to HIR, and emit the existing Cranelift object.
2. Link that object into a temporary shared object using `ld` (binutils), not a C compiler.
3. Load it with `dlopen(RTLD_NOW)`; runtime ABI symbols are exported from the Rust `hl` host executable by the platform-specific `build.rs` linker argument.
4. Create the runtime context, invoke `hl_entry`, report sticky diagnostics or copy the output buffer, then destroy the context and remove temporary files.

The command currently targets Linux x86_64. It executes native machine code, including `print`, `io_read_line`, `fs_read` and `fs_write`, without invoking the C backend. It is a native-code runner hosted inside the `hl` executable, **not yet a separately distributable executable generated per program**. The C-free CI gate builds the Rust host/runtime with bundled `rust-lld` through a small linker-driver script that supplies the Linux CRT objects after removing GCC/Clang; only libc/libgcc development link inputs remain. CI run #47131531832 passed this gate, including standalone runtime tests and all four native CLI integration cases.

## HIR coverage matrix (experimental; bounded subset)

| HIR construct | Cranelift status | Constraints / evidence |
|---|---|---|
| `StmtKind::Let`, `Assign`, `IndexAssign` | Implemented | Module/function bindings; aggregate writes use existing runtime clone/set helpers |
| `StmtKind::Block`, `If`, `While`, `Break`, `Continue`, `Return` | Implemented | CFG lowering and function early-return/loop-control tests |
| `StmtKind::Print` | Implemented | Number, Bool, UTF-8 String, Array and Map; exact captured output tested |
| `ExprKind::Number`, `Bool`, `Read`, `Binary`, `Ternary` | Implemented with type restrictions | Finite numbers only; arithmetic/comparison operators require Number operands; ternary condition is Bool and branches must match |
| `ExprKind::String`, `Length`, `Index` | Implemented | UTF-8 scalar indexing; strings, arrays and maps use standalone runtime |
| `ExprKind::Array` | Implemented with restriction | Homogeneous Number or Bool literals; no string/mixed/nested aggregate literals yet |
| `ExprKind::Map` | Implemented with restriction | Literal Number/Bool/String keys; homogeneous Number/Bool/String values |
| `ExprKind::Closure`, `Call` | Implemented with restriction | Statically resolvable direct calls and closures capturing the immediate parent; escaping/dynamic function values rejected |
| `ExprKind::Builtin(IoReadLine)` | Implemented | Zero arguments; shared bounded UTF-8 reader |
| `ExprKind::BuiltinCall(FsRead/FsWrite)` | Implemented | Shared filesystem contract, explicit process permission |
| Other builtin expressions/calls | Rejected explicitly | No silent fallback or synthesized zero |

This is coverage of the current HIR variants with explicit type/escape restrictions, **not** a claim that every source-language value combination is supported. Unsupported combinations fail during lowering with a diagnostic. In particular, heterogeneous/nested array literals, array-of-string values, dynamic/escaping closures and non-finite numeric literals remain out of scope for this backend increment.

The matrix is backed by the focused unit tests in `cranelift_control.rs`, `cranelift_typed.rs`, `cranelift_aggregates.rs`, `cranelift_functions.rs` and `cranelift_runtime_value.rs`, plus the runtime-linked module-entrypoint CI test. Cranelift remains opt-in/experimental; `hl build` still uses the C backend.

## Program-level HIR coverage and validation (2026-12-06)

The module-entrypoint differential suite now exercises each supported HIR family with real .hl programs. The shared successful-program helper compares output from the interpreter, hl cranelift-run and the C backend:

- module_control_flow_matches_interpreter: module Let/Assign, If, While, Break, Continue and block sequencing.
- module_direct_calls_and_early_returns_match_interpreter: direct calls, function parameters, Return and early-return control flow.
- module_scalar_string_and_closure_expressions_match_interpreter: arithmetic, numeric comparisons, Bool ternary, recursion, immediate-parent closure capture, string Length and Unicode-scalar Index.
- module_aggregate_copy_and_index_mutation_match_interpreter: Number/Bool arrays; Number/Bool/String map keys and values; duplicate keys; Length, Index, Assign and IndexAssign.
- aggregate_function_parameters_match_interpreter: Number arrays/maps, Bool arrays, String values and Map(String) parameters, including value-copy isolation.
- Builtin integration tests cover io_read_line, fs_read and fs_write; differential error tests cover EOF, invalid UTF-8, oversized input, missing filesystem paths, array invalid/out-of-range indices and missing map keys.

Runtime budget coverage includes evaluation-step exhaustion, repeated array/map allocation until the configured heap budget is exhausted, failure-atomic rollback, deep-clone recursion limits, output-byte limits and recursive output-formatting limits. Runtime helper tests also verify that generated-code failures preserve actionable diagnostics and that the first failure remains sticky.

Unsupported shapes are not silently lowered: heterogeneous arrays/maps, nested aggregate literals and escaping/dynamic closure values remain explicit lowering errors. rejects_unsupported_aggregate_literal_shapes_without_partial_objects verifies representative rejections and confirms that no partial object is left behind. Runtime ABI deep-clone support for nested arrays/maps remains covered separately; it does not imply that nested aggregate source literals are accepted by the current HIR lowering.

The complete CI workflows for both push run #47678547777 and pull_request run #47678551061 passed at HEAD b6012d3f5668db6ea1aca00625f2ec360834b5f9, including unit/integration tests, standalone runtime, C ABI, examples, interpreter/C-backend comparison, release CLI, cargo install, and the Cranelift job with GCC/Clang removed. Cranelift remains opt-in; this validation does not make it the default backend or produce a standalone executable per .hl program.

## Builtin ABI (implemented; experimental lowering)

- `io_read_line()` is a zero-argument builtin returning a context-owned UTF-8 string handle. The interpreter and standalone runtime share `src/stdlib_io.rs`: LF and CRLF are stripped, a final line without LF is accepted, an empty line is distinct from EOF, and content is limited to 65,536 bytes. EOF has status `HL_RUNTIME_END_OF_INPUT`; read errors, invalid UTF-8 and over-limit input remain distinct failures. Tests use an injected `BufRead` reader, so CI does not block on stdin.
- `fs_read(path)` and `fs_write(path, content)` reuse `src/stdlib_fs.rs` in the interpreter and standalone runtime. Filesystem access is denied unless `HACKLANG_ALLOW_FS=1`; paths are limited to 4,096 bytes and reject empty/NUL values; file contents are limited to 1 MiB and must be UTF-8. Writes use exclusive creation and never overwrite an existing path.
- `HACKLANG_ALLOW_FS=1` is a process permission gate, **not a filesystem sandbox**. The runtime inherits the process's OS permissions; symlink traversal and path races are not confined by this flag.
- HIR lowering imports the corresponding runtime helpers and records nonzero helper statuses in the sticky context diagnostic. This is exposed only through the opt-in `hl cranelift-run` command; it does not change `hl run` (interpreter) or `hl build` (C backend).
