# Cranelift function ABI — design contract

Status: **proposed design; not implemented and not yet a compatibility promise**.

This document defines the boundary required before Cranelift lowers HackLang functions. It is deliberately separate from the C backend ABI. The C backend remains the product backend; Cranelift remains isolated until whole-program lowering, runtime support, linking and differential validation are complete.

## 1. Constraints inherited from HackLang

The HIR is authoritative for function identity and call semantics:

- `FunctionId` is the stable identity of a function in one lowered program.
- Parameters and ordinary bindings share the `BindingId` space.
- Each function has an ordered parameter list, a body, a lexical parent and ordered capture metadata.
- Captures refer to resolved binding identities and record read/write access.
- Calls may be direct or dynamic. Recursive and mutually recursive functions are valid.
- Closures capture shared mutable environment cells, not snapshots.
- A returned closure must keep its captured cells and parent environments alive.
- Closures may be nested in arrays/maps; cycles are possible and must remain compatible with the existing tracing-GC semantics.

The implementation must consume the existing HIR and memory/capture plans. It must not create a second name resolver, capture analyser, ownership model or escape analysis.

## 2. ABI layers

Keep three layers distinct:

1. **HackLang value semantics:** dynamic values and errors as defined by the interpreter and HIR.
2. **Cranelift internal function ABI:** calls between generated HackLang functions in one native module.
3. **Runtime/host ABI:** calls from generated code into runtime helpers and, later, host libraries.

Do not expose Cranelift's internal calling convention as a public/plugin ABI. Do not assume the C backend's generated function names or C stack layout are reusable as the Cranelift ABI.

## 3. Initial internal ABI proposal

Use one uniform, pointer-oriented entry signature for generated HackLang functions:

```text
hl_fn_<FunctionId>(
    execution_context: *mut HlExecutionContext,
    closure:           *mut HlClosure,
    args:              *const HlValue,
    argc:              usize,
    out:               *mut HlValue
) -> HlStatus
```

This is a logical signature, not a declaration that these Rust/C structs or symbols already exist.

- `execution_context` identifies the active runtime/root state and the caller/activation relationship. The concrete layout must be owned by the Cranelift runtime interface, not copied from private C structs.
- `closure` is null only for a function with no closure instance. Otherwise it identifies the closure descriptor whose capture cells are shared with sibling closures and the defining environment.
- `args` points to arguments in source evaluation order. The caller evaluates the callee and every argument exactly once, left-to-right, before entering the callee.
- `argc` is checked against the HIR parameter count before parameter materialization. A mismatch must produce the same error class and user-visible message as the interpreter.
- `out` is caller-owned result storage. The callee writes exactly one result on success. A failure status must not expose an uninitialized result.
- `HlStatus` distinguishes success from a runtime failure/trap. The initial implementation must preserve error identity/message; it must not silently convert errors into numeric zero.

Use the target's default native calling convention for generated-to-generated calls. Runtime helper declarations must use the exact host ABI declared by the runtime interface. Keep the ABI pointer-oriented so aggregate values and return values do not depend on target-specific struct-return or large-argument rules.

### Why uniform entry points first

A single signature makes direct calls, dynamic calls, recursion and higher-order calls share one dispatch path. It avoids prematurely specialising functions by arity or value type, and allows the backend to validate function identity and argument count centrally. Optimised direct-call paths may be added later only if they preserve this contract and are tested against the uniform path.

## 4. Parameter and activation materialisation

At function entry:

1. Validate the closure/function identity and argument count.
2. Create a fresh activation associated with the execution context. Recursive calls must never share activation-local storage.
3. Materialise each argument according to the existing `FunctionActivationPlan` parameter destination, preserving source argument order.
4. Parameters assigned to ordinary frame slots live in this activation.
5. Parameters assigned to capture cells initialise or update the exact shared cell prescribed by the capture plan; do not copy them into an unrelated local slot.
6. Install the closure's capture-cell references in the order recorded by `Function.captures`.
7. Register activation frames and live temporary values as GC roots before any operation that can allocate or collect.

Do not infer parameter destinations from slot numbers or names. Consume the explicit HIR/memory-plan metadata.

## 5. Capture and closure representation

A closure descriptor contains at minimum:

- stable `FunctionId`;
- ordered references to shared capture cells;
- runtime ownership/liveness information required by the runtime.

The generated function receives the closure descriptor separately from its arguments. Capture lookup is by the deterministic capture index associated with the HIR capture order. The capture cell is the canonical mutable storage location.

Required invariants:

- Two closures capturing the same binding observe the same cell.
- Writes through either closure are visible to the other.
- Returning a closure preserves its cells and all reachable parent state.
- Self-recursive and mutually recursive closures resolve through predeclared cells.
- Tracing must include closure captures and closures nested in arrays/maps.
- Temporary closure values and argument values remain rooted across nested calls and collection.

No raw pointer into a lexical stack/arena lane may outlive that lane. Do not replace tracing with reference counting alone.

## 6. Return, errors and control-flow exits

A function has one logical result slot and one status result.

- Explicit return evaluates its expression once, protects the value while unwinding, writes it to `out`, then returns success.
- Expression-bodied functions return the expression value.
- A block body that falls through follows the interpreter's existing implicit-zero rule.
- Runtime errors propagate as failure status with the interpreter-compatible diagnostic.
- Return, runtime failure and future cancellation/unwind paths release activation-local resources exactly once.
- A returned aggregate or closure must be promoted/copied into storage whose lifetime is at least the caller's before callee activation storage is released.

Break and continue are intra-function control-flow edges; they must never cross a function boundary. A return inside a nested block exits the current function only.

## 7. Evaluation order and dynamic dispatch

- Evaluate the callee first, then arguments from left to right, exactly once.
- Protect intermediate values as roots while later arguments are evaluated.
- Direct calls may use a statically known `FunctionId`, but must obey the same arity, status and value rules.
- Dynamic calls validate that the callee is a function value, resolve its `FunctionId`, and dispatch through the same ABI.
- Non-function callees and arity mismatches must match interpreter diagnostics.
- Recursive and mutually recursive calls use independent activations and the same dispatch contract.

## 8. Runtime value and status layout

The current C runtime uses a tagged `HlValue` with Number, Bool, String, Array, Map and Closure variants. That is useful semantic evidence, but its private C layout is **not** automatically the Cranelift runtime layout.

Before implementation, define a runtime-owned, target-checked representation for:

- value tag and payload;
- UTF-8 string pointer/length and embedded-NUL handling;
- array/map handles;
- closure handles;
- execution context and activation;
- status/error payload and diagnostic ownership.

Prefer opaque pointers/handles at the ABI boundary. If a concrete tagged value struct is used internally, assert its size, alignment and field offsets in Rust/C interoperability tests for every supported target. Do not pass an aggregate struct by value across the boundary.

## 9. External/runtime calls

Runtime helpers must be declared from one central ABI table, including symbol, calling convention, parameter/result types, allocation effects, GC effects and failure behaviour.

A helper that may allocate or trigger collection must declare that effect so the lowering roots all live values across the call. Helpers must not retain pointers to caller stack temporaries beyond the call unless the contract explicitly transfers ownership.

The first function-call milestone should use only the minimal runtime surface needed for activation, closure/capture access, value copying/rooting and error propagation. Strings, arrays/maps, I/O and host FFI remain separate capabilities; do not pull them into the first ABI milestone by accident.

## 10. Required validation before enabling function lowering

- ABI signature and layout tests on the initial Linux x86-64 target.
- Direct call, dynamic call, zero-argument and multi-argument tests.
- Too few/many arguments and non-function callee error parity.
- Return from nested blocks and implicit-zero fallthrough.
- Recursion and mutual recursion with independent activation frames.
- Mutable shared captures and sibling closures.
- Returned closures and escaping closure-containing aggregates.
- Left-to-right side-effecting argument evaluation.
- GC stress where a later argument allocates/collects while earlier arguments or the callee are temporary roots.
- ASan/UBSan (and leak checks where supported) for runtime integration.
- Differential comparison against the interpreter for values and errors.

Only after these tests pass should the function subset be considered supported by the isolated Cranelift backend. This does not by itself authorise connecting Cranelift to `hl build`.

## 11. Explicit non-goals

- No changes to the existing memory model, ownership tokens, region planning or escape analysis.
- No changes to the C backend or its runtime.
- No new public FFI/plugin ABI.
- No strings/collections/I/O expansion in the first function ABI milestone.
- No integration into `hl build`, default-backend switch, own linker, GPU or cross-compilation.

## 12. Implementation sequence

1. Review this contract against the concrete HIR and runtime metadata; resolve any mismatch before code.
2. Add ABI types and signature/layout tests in the isolated Cranelift module.
3. Implement activation creation and parameter materialisation for numeric/boolean functions without captures.
4. Add direct calls and return/error propagation.
5. Add dynamic dispatch, recursion and mutual recursion.
6. Add capture cells and escaping closures, with GC-root and sanitizer coverage.
7. Expand value kinds/runtime helpers only as separate, tested increments.

The ABI document is a design gate, not evidence that any of these implementation steps are complete.
