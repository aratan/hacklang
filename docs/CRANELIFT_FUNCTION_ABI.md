# Cranelift function ABI — design contract

Status: **ABI design proposal; no stable runtime ABI is selected or promised**.

Implementation status and the staged plan now live in [CRANELIFT_BACKEND_ROADMAP.md](CRANELIFT_BACKEND_ROADMAP.md). This document retains the original ABI questions and constraints; read it together with that roadmap. Cranelift currently lowers a limited Number/Bool function subset and non-escaping lexical closures, but remains isolated from `hl build`. The C backend remains the product backend until the roadmap's replacement gates pass.

## 1. Verified HIR and analysis facts

The current `src/hir.rs` defines:

- `Program` with module statements, scopes, bindings, functions and `capture_storage`.
- `Function` with `FunctionId`, optional lexical parent, scope, ordered `params: Vec<BindingId>`, `FunctionBody` and ordered captures.
- `FunctionBody` with either an optional expression, statements, and an `implicit_zero_return` flag.
- `Capture` with a `BindingId` and read/write facts.
- `ExprKind::Closure(FunctionId)` and `ExprKind::Call { callee, args }`.

The current `src/capture.rs` defines a logical `CaptureStoragePlan`. Captured bindings are classified as module cells or activation cells owned by a `FunctionId`; this plan does not allocate cells.

The current `src/memory.rs` **does define `FunctionActivationPlan`**, nested in the broader `MemoryPlan`. It includes storage classes, captured-cell identities, deterministic cell slots, frame slots, frame-slot count, parameter destinations in source argument order (`ActivationBindingSlot::Frame` or `CaptureCell`) and ownership-token identities. `hir_native.rs::function_definition` consumes this plan when generating C functions. It is therefore a real, existing storage plan—not a fictional type—but it is analysis/codegen metadata, not itself a Cranelift runtime ABI.

Correction to the previous revision: the type was absent from `hir.rs`, but present in `memory.rs`. Cranelift must inspect and consume this existing plan rather than recreate parameter mapping or infer slots from `BindingId`. The current Cranelift function lowering validates and consumes this plan for parameter destinations and captured-cell placement. This does not make the plan a runtime ABI.

The implementation must reuse resolved HIR identities and existing capture/storage analysis. It must not create a second name resolver, capture analyser, ownership model or escape analysis.

## 2. ABI layers and unresolved runtime facts

Keep three layers distinct:

1. **HackLang value semantics:** values, call errors and evaluation behaviour defined by the interpreter and HIR.
2. **Cranelift internal function ABI:** calls between generated HackLang functions in one native module.
3. **Runtime/host ABI:** calls from generated code into runtime helpers and, later, host libraries.

The inspected HIR and analysis modules do not establish the concrete runtime layouts for an execution context, closure, activation, value, root frame or status/error object. Nor do they establish that the C runtime's private structures can safely be reused by Cranelift.

Before selecting a concrete ABI, inspect and document the actual runtime implementation and interpreter call semantics. Do not copy private C layouts or claim that proposed symbols/types already exist.

## 3. Candidate internal entry shape (not yet selected)

A uniform pointer-oriented entry point is a candidate worth evaluating:

```text
hl_fn_<FunctionId>(
    execution_context,
    closure,
    args,
    argc,
    out
) -> status
```

All names above are **logical placeholders**, not existing Rust/C types, symbols or declarations. The concrete pointer types, integer widths, calling convention, result representation and status semantics remain undecided.

Evaluate this candidate against:
- Cranelift's target-specific signature and call APIs;
- the actual runtime value representation and allocation model;
- direct and dynamic call dispatch;
- error propagation and interpreter diagnostics;
- root registration and collection during nested calls;
- whether a uniform argument slice adds avoidable boxing/copying overhead.

Do not freeze this signature or implement it until those questions are answered. A specialised direct-call ABI may be considered later, but it must preserve HackLang semantics and have differential tests.

## 4. Parameter and activation requirements

Verified facts:
- Parameter order is represented by `Function.params`.
- Parameter identities are `BindingId` values.
- Binding metadata includes scope, mutability and optional `function_owner`.
- Captured-binding storage classification is available through `Program.capture_storage`.

Already specified by `FunctionActivationPlan`:
- per-function frame-slot mapping and frame-slot count;
- deterministic captured-cell mapping;
- parameter destinations in source argument order;
- storage classes and ownership-token identities.

Still unresolved for Cranelift:
- how its generated activation maps those planned slots to Cranelift stack slots or runtime frame storage;
- how captured parameter cells are allocated/initialised and connected to closure capture references;
- how the existing C runtime root-frame protocol is represented or replaced in the isolated Cranelift runtime;
- how nested calls preserve live temporaries across collection;
- whether any plan assumptions require backend-specific adaptation without changing the existing memory/ownership analysis.

Continue consuming the existing plan as the source of truth. Do not duplicate its analysis. Any mapping from plan entries to Cranelift values/slots must be explicit and tested. Recursive calls must receive independent activation-local state.

## 5. Capture and closure requirements

The HIR provides ordered capture metadata by `BindingId`; `CaptureStoragePlan` identifies module-owned versus function-activation-owned captured storage. The physical closure descriptor and cell representation remain undefined for Cranelift.

Required semantic invariants to verify against the interpreter:
- Closures capturing the same binding observe the same mutable cell.
- Writes through one closure are visible through another closure that captures that binding.
- A returned closure keeps all captured state alive.
- Nested closures resolve parent captures correctly.
- Recursive and mutually recursive closure bindings behave identically to the interpreter.
- Values reachable through closure captures are traced/rooted according to the actual runtime's collector.

Do not invent a closure struct or assume capture indices are interchangeable with `BindingId`. Define and test an explicit mapping.

## 6. Return, errors and control-flow exits

The HIR explicitly records expression-bodied functions and the block-body `implicit_zero_return` rule. Explicit returns are represented by `StmtKind::Return(Expression)`.

Before lowering, establish from the interpreter:
- exact evaluation and return semantics;
- behaviour for fallthrough;
- runtime error representation and diagnostic parity;
- cleanup/unwind behaviour;
- lifetime requirements for returned dynamic values and closures.

Break and continue are intra-function control-flow edges. A return inside a nested block exits the current function only.

Do not introduce a status/result ABI that loses error identity or silently substitutes a value on failure.

## 7. Evaluation order and dispatch

The HIR represents calls as a callee expression plus ordered argument expressions. The actual interpreter implementation must be inspected to confirm evaluation order and exact error behaviour before those are encoded as backend invariants.

The backend must support, with interpreter parity:
- direct calls where the callee is statically known;
- dynamic calls through closure/function values;
- arity mismatch and non-callable callee errors;
- recursion and mutual recursion;
- exactly-once evaluation of side-effecting callee/argument expressions.

Do not assume an order solely from the shape of the HIR.

## 8. Runtime value and status layout

The concrete Cranelift value/status layout is **not specified by the HIR**. Inspect the active runtime source and tests before deciding whether to reuse or wrap any existing representation.

Before implementation, record:
- tag and payload representation;
- string encoding, length and embedded-NUL behaviour;
- array/map and closure handles;
- execution context and activation ownership;
- status/error payload and diagnostic lifetime;
- allocation and collection effects of each runtime helper.

Prefer opaque handles at the boundary where practical. Any Rust/C shared layout needs size, alignment and field-offset assertions for every supported target. Do not pass an aggregate by value across an ABI boundary until target-specific rules are explicitly tested.

## 9. Runtime helper contract

Runtime helpers must be declared from one central Cranelift runtime ABI table. For each helper record symbol, calling convention, argument/result types, allocation effects, collection/root effects and failure behaviour.

A helper that can allocate or collect must declare that effect so lowering can protect all live values. Do not retain pointers to caller stack temporaries beyond their valid lifetime unless the contract explicitly transfers ownership.

The first function-call milestone should use the smallest runtime surface possible. Strings, arrays/maps, I/O and host FFI remain separate capabilities.

## 10. Required validation before enabling function lowering

- ABI signature and layout tests on the initial supported target.
- Direct call, dynamic call, zero-argument and multi-argument tests.
- Too few/many arguments and non-callable callee error parity.
- Expression-bodied return and block fallthrough parity.
- Return from nested blocks.
- Recursion and mutual recursion with independent activation state.
- Mutable shared captures, nested captures and sibling closures.
- Returned closures and closure-containing aggregates.
- Side-effecting callee/argument evaluation order.
- Collection stress while call temporaries are live.
- ASan/UBSan (and leak checks where supported) for runtime integration.
- Differential comparison against the interpreter for values, side effects and errors.

Only after these tests pass should the supported function subset be considered implemented in the isolated Cranelift backend. This does not authorise connecting Cranelift to `hl build`.

## 11. Explicit non-goals

- No changes to memory, ownership, region planning or escape analysis.
- No changes to the C backend or its runtime.
- No new public FFI/plugin ABI.
- No strings/collections/I/O expansion in the first function ABI milestone.
- No integration into `hl build`, default-backend switch, own linker, GPU or cross-compilation.

## 12. Implementation sequence

1. Inspect interpreter function invocation, closure creation, capture-cell lifetime, runtime values and GC roots. Record verified behaviour and source locations.
2. Reconcile this contract with those concrete implementations; decide whether the candidate entry shape is viable.
3. Define Cranelift ABI types and target/layout tests without connecting them to `hl build`.
4. Consume `MemoryPlan.function_activations` and implement activation/parameter mapping for numeric/boolean functions without captures.
5. Add direct calls, return and error propagation; then dynamic calls and recursion.
6. Add capture cells and escaping closures with collection stress and sanitizer coverage.
7. Expand value kinds/runtime helpers as separate tested increments.

This document is a design record, not evidence that the full function ABI or whole-program backend is implemented. For the actual implementation state and phase acceptance criteria, see `docs/CRANELIFT_BACKEND_ROADMAP.md`.
