# Cranelift backend: ABI and implementation contract

## Estado consolidado — 2026-12-06

Esta sección prevalece sobre las notas históricas de fases inferiores cuando describen estados anteriores.

- **Intérprete:** `hl run` continúa siendo el motor de referencia.
- **Backend de producto:** `hl build` continúa usando HIR → C → GCC/Clang. No se ha cambiado el backend predeterminado.
- **Backend Cranelift experimental:** PR #71 añade un entrypoint de módulo `hl_entry`, reutiliza el lowering existente de funciones/control/agregados y el runtime standalone, e incorpora `print`, `io_read_line`, `fs_read` y `fs_write`.
- **Runner:** `hl cranelift-run` genera código máquina Cranelift, enlaza un objeto temporal con `ld`, lo carga mediante `dlopen` y ejecuta el entrypoint dentro del proceso anfitrión `hl`. Está limitado a Linux x86_64 y **no** genera un ejecutable autónomo por cada archivo `.hl`.
- **Sin GCC/Clang:** la CI dedicada elimina GCC/Clang y valida la construcción del host/runtime con `rust-lld`, además de ejecutar las pruebas del runner. Esto prueba independencia del compilador C para esa ruta experimental, no independencia del linker del sistema ni un producto autónomo.
- **Cobertura:** el subconjunto soportado y sus restricciones están documentados en [CRANELIFT_RUNTIME_ABI.md](CRANELIFT_RUNTIME_ABI.md). Las pruebas diferenciales de programas completos se amplían en `tests/cranelift_parity.rs`.
- **Gates abiertos:** [#74 cobertura HIR/paridad](https://github.com/aratan/hacklang/issues/74) y [#75 ejecutable nativo independiente](https://github.com/aratan/hacklang/issues/75). La biblioteca estándar de sistema se sigue en [#48](https://github.com/aratan/hacklang/issues/48).
- **Reglas de reutilización:** no crear otro runtime, otro lowering de control/funciones, ni volver a implementar memoria, ownership, escape analysis o closures ya validados. Mantener el backend C hasta que los gates estén cerrados.

PR #71 permanece abierta y en draft hasta cerrar la validación diferencial necesaria. No se debe anunciar paridad completa ni sustituir `hl build` basándose únicamente en que Cranelift emite y ejecuta objetos nativos.


Status: **Phase A implementation present and CI-validated on PR #69 HEAD `841a9624f88a050e8c8e2499089f69fb3290cff6`; Cranelift remains experimental and does not replace the C backend**.

This document distinguishes implemented behaviour from design requirements. It is not a promise of ABI compatibility. The supported production path remains `hl build` through HIR → C → GCC/Clang until the acceptance gates at the end of this document are met.

## 1. Current verified implementation

The following is present in `main` at base commit `c91599171aa8f49f90630c7d289a8b564a782fed`, with the Phase A function-body control-flow extension implemented and validated in PR #69:

- Shared frontend, AST, HIR, capture analysis and memory planning. Cranelift must consume these; it must not recreate them.
- Typed Number/Bool expression lowering: finite numeric and boolean literals, arithmetic, comparisons and ternaries.
- Top-level statement lowering: bindings, assignment, blocks, if/else, while, break, continue and return, with SSA block parameters/merges.
- Numeric/boolean functions with independent activations, parameters, direct calls and recursion.
- Lexical, non-escaping closures with numeric shared capture cells, limited to statically resolved calls and immediate-parent captures.
- Object emission for isolated test/programming paths.

Function bodies now reuse the shared statement/control-flow lowering, including nested blocks, `if/else`, loops, `break`, `continue` and `return`, with function-call-aware expression lowering and writes to shared captured cells. The supported value/capture subset remains deliberately limited. Captured cells use activation-local storage and are not valid for closures that outlive the creating activation.

The Cranelift emitters are not connected to `hl build`. They do not yet compile arbitrary `hir::Program` values, provide the full runtime surface, or produce a standalone product executable. Emitting an object is not equivalent to producing a complete executable.

## 2. Existing analysis facts and invariants

- `hir::Program` contains module statements, scopes, bindings, functions and capture-storage metadata.
- `hir::Function` contains its `FunctionId`, lexical parent, ordered parameter `BindingId` values, body and ordered captures.
- `capture::CaptureStoragePlan` classifies captured storage as module-owned or activation-owned.
- `memory::MemoryPlan` contains `FunctionActivationPlan`: frame slots, captured-cell identities/slots, parameter destinations in source order and ownership-token metadata.
- The Cranelift function emitter already calls `memory::validate_function_activation_plan` and consumes `FunctionActivationPlan` for parameter and capture-cell placement.
- `cranelift_typed` is the shared Number/Bool expression lowering used by the typed and control-flow emitters.

These are analysis/code-generation plans, not a complete runtime ABI. Do not infer slot identity from `BindingId`, duplicate capture analysis, or alter memory/ownership/escape analysis to work around a backend gap. A backend-specific mapping must be explicit and tested.

## 3. Semantics that must remain identical

The interpreter is the semantic reference. The native backend must preserve:

- independent activation state for recursion and nested calls;
- source-order evaluation of the callee and arguments, exactly once;
- arity and non-callable errors;
- lexical closure environments and shared mutable capture identity;
- closure lifetime when a closure escapes its creating activation;
- return/fallthrough, nested-block return, break and continue behaviour;
- value equality, truth and numeric edge cases;
- allocation failure, resource limits, runtime errors and diagnostics;
- root visibility of every live value across calls that may allocate or collect.

Do not turn unsupported semantics into silent fallbacks, zero values or copied captures. Reject unsupported HIR before writing an object, and ensure rejected compilation leaves no partial output.

## 4. ABI layers

Keep these concerns separate:

1. HackLang value and evaluation semantics, defined by the interpreter/HIR.
2. Internal ABI between generated Cranelift functions.
3. Runtime-helper ABI between generated code and the native runtime.
4. Host/platform ABI for process, filesystem, sockets and external libraries.

A uniform entry point such as

```text
hl_fn(context, closure, args, argc, out) -> status
```

is only a candidate, not a selected ABI. The exact pointer types, calling convention, integer widths, result representation and status/error contract must be decided from measured needs and target-specific layout tests. Do not copy private C runtime structures into Rust/Cranelift by assumption.

A specialised direct-call ABI may coexist with a uniform dynamic-call ABI, but both must preserve evaluation order, errors, roots and closure semantics.

## 5. Runtime contract required before escaping closures

The current C runtime contains tagged values for Number, Bool, String, Array, Map and Closure; frame slots; cells; closure descriptors; environment/arena allocation; ownership records; and root registries for active frames and protected temporaries. These are implementation facts about the C runtime, not an automatic Cranelift ABI.

Before enabling escaping closures in Cranelift, specify and test:

- opaque execution-context, value, closure, cell and activation handles;
- stable capture ordering and explicit mapping from `BindingId` to closure capture slots;
- heap lifetime for cells captured beyond a parent activation;
- root registration for frames, values, arguments, return values and closure graphs;
- collection behaviour during nested calls and helper calls;
- ownership cleanup/unwind and error propagation;
- allocation limits and failure behaviour;
- target layout, alignment and calling convention.

Every runtime helper must have a central declaration recording its symbol, signature, calling convention, allocation/collection effects, root effects and failure behaviour. Values live across a helper that may collect must be rooted before the call. Never retain a pointer into a caller stack activation beyond its lifetime.

## 6. Implementation phases and gates

### Phase A — unify function-body lowering

Reuse the existing control-flow implementation rather than fork it. Refactor statement lowering behind a context that can lower expressions through the function-call-aware path and can read/write captured cells as shared locations.

First support functions without captures:
- nested blocks and lexical scope exit;
- if/else and SSA merges, including branches that return;
- while, break and continue;
- explicit return and implicit fallthrough;
- Number/Bool values and direct/recursive calls in conditions and expressions.

Then support the same constructs in non-escaping closures, preserving shared capture cells. A merge must never replace a captured-cell write with a copied SSA value. Add differential tests for every control-flow edge.

**Gate status:** PR #69 HEAD `841a9624f88a050e8c8e2499089f69fb3290cff6` passed the complete Rust CI: type-check, build, unit tests, supported `.hl` examples, interpreter/native comparison, release executable and `cargo install`. Added focused regressions cover branch returns, loop control/calls in conditions, shared mutable captures across branches/blocks and loop iterations, and boolean returns. This validates the current Number/Bool non-escaping subset only; it does not establish full language parity.

### Phase B — complete value model and runtime ABI

Implement tagged values and runtime helpers for strings, arrays, maps and closures, with consistent equality, indexing, assignment, bounds/errors and resource limits. Keep runtime helper declarations central. Add target ABI/layout tests and sanitizer runs.

**Gate:** every supported value operation has interpreter parity for values, side effects and errors; allocation/collection stress passes under ASan/UBSan where supported.

### Phase C — escaping and dynamic closures

Implement heap-backed capture cells, closure descriptors and dynamic dispatch. Support closures returned, passed as arguments, stored in aggregates, nested/grandparent captures, sibling mutation and mutual recursion. Integrate with roots/collection and ownership cleanup.

**Gate:** closures remain valid after parent return; all reachable capture graphs survive collection; unreachable graphs are reclaimed; no use-after-free/double-free/leak regressions; differential and sanitizer suites pass.

### Phase D — whole-program lowering

Lower module-level statements, global/module cells, all supported function declarations and call sites from one HIR program. Implement runtime builtins and the same I/O/filesystem/process/network surface that is promised by the language. Unsupported operations must be diagnosed at compile time.

**Gate:** the full language conformance suite passes through Cranelift; every existing native-backend fixture has equivalent behaviour; no C source is generated or compiled.

### Phase E — executable production pipeline

Add `hl build --backend cranelift` as an opt-in path only after Phases A–D. Initially use a system linker if necessary; linker independence is a separate later goal. Validate executable startup, exit status, stdout/stderr, paths with spaces, runtime packaging and reproducible CI artifacts.

Run the same corpus through interpreter, C backend and Cranelift. Keep C as default until the Cranelift path has complete parity and release CI on supported platforms.

**Gate to replace C:** full conformance and differential suites pass; sanitizer and resource-limit suites pass; all production examples and project fixtures build/run; documented platform support; release CI produces and executes artifacts without invoking GCC/Clang for source compilation; rollback path is available. Only then change the default and consider removing C generation/runtime.

## 7. Explicit non-goals during backend bring-up

- Do not reopen or duplicate memory planning, ownership or escape analysis absent a demonstrated semantic defect.
- Do not change the C backend to make Cranelift appear complete.
- Do not connect experimental emitters to the default `hl build` path before the gates.
- Do not implement a private linker, GPU backend, Windows or cross-compilation as prerequisites for the first native replacement.
- Do not claim a phase complete based solely on successful object emission.

## 8. Required validation on every increment

- Run formatting, type-check, build and the complete Rust test suite.
- Run the existing CLI, examples, differential and native executable CI jobs.
- Add a focused regression for each newly supported HIR construct.
- Verify unsupported input fails before output creation.
- Test the exact PR head SHA; merge only after its full CI succeeds.
- Record implemented scope and remaining unsupported constructs in this document and issue #49.
