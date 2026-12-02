# Cranelift runtime ABI

Status: **Number/Bool scalar ABI and an opaque execution context with step-budget diagnostics are implemented in a standalone Rust shared library; a generated Cranelift object is linked to and executes a scalar helper in Linux x86_64 CI; the context step-helper call is added to the integration test and awaits its own CI run.**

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

## Implemented scalar ABI

Implementation:
- Rust implementation: `src/cranelift_runtime_value.rs`
- Public C declarations: `include/hacklang_cranelift_runtime.h`
- Standalone shared runtime crate: `runtime/cranelift/`
- C ABI smoke test: `tests/cranelift_runtime_abi_layout.c`

Contract:
- `#[repr(C)] HlCraneliftValue`: 16 bytes, 8-byte alignment; tag offset 0, reserved flags offset 4, payload offset 8.
- Tags: Number = 1 (IEEE-754 f64 bits), Bool = 2 (payload exactly 0 or 1). Reserved flags must be zero.
- Status codes distinguish success, null pointers, unsupported tags, malformed values, division by zero, allocation failure, invalid limits, exhausted step budgets and undersized diagnostic buffers.
- Division by zero returns an explicit error and leaves the output unchanged, matching the interpreter and native C backend.
- An opaque context can be created/destroyed, consumes a configured evaluation-step budget and stores a bounded diagnostic without allocating after creation. Diagnostic retrieval is caller-buffer based and failure-atomic.
- Exported helpers: truthiness, equality and Number add/subtract/multiply/divide.
- Helpers do not allocate, collect, retain values or require roots. Output slots are written only after input validation succeeds.
- Rust compile-time assertions and tests pin layout and scalar semantics, including NaN, signed zero, malformed values and failure atomicity.
- C static assertions independently pin the same layout. CI builds the cdylib, links a C caller against it and executes the smoke test.

This ABI covers scalar Number/Bool values and context lifecycle/step diagnostics. It does not define managed-value layouts, string/array/map handles, heap roots or closure representation. The generated Cranelift object calls the Number add helper; the C client exercises context diagnostics. A second generated call to the context step-budget helper is pending CI validation.

## Helper manifest and remaining proposals

`src/cranelift_runtime.rs` is the central helper manifest. It records exact scalar and context signatures and marks them implemented in the standalone runtime. Managed aggregate and indexing helpers remain proposals with explicit allocation/collection and root effects.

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
- [ ] Validate the generated-object call to the context step helper in CI.
- [x] Add an opaque context, evaluation-step budget and bounded diagnostic transport.
- [ ] Add heap/resource limits and diagnostic propagation from generated code.
- [ ] Add managed strings, arrays and maps with differential tests.
- [ ] Add allocation/root stress tests before implementing escaping closures.
- [ ] Add closures and full-program lowering after runtime semantics are stable.

Do not change memory planning, ownership or escape analysis as part of this phase. Do not connect this runtime to CLI execution until generated code, linking, error paths and semantic parity are validated.
