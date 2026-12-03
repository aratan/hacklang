//! Runtime-helper manifest for the experimental Cranelift backend.
//!
//! Central contract inventory for the standalone runtime. Scalar, context,
//! string, array and map helpers are implemented in the Rust runtime crate;
//! this manifest does not describe or depend on the private C runtime ABI.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperPhase {
    ImplementedInRuntime,
    Proposed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootEffect {
    /// No GC roots are required across the call: it cannot collect or retain borrowed values.
    None,
    /// Caller must keep every input value live for the complete call.
    InputsMustBeRooted,
    /// Caller must root inputs and the output slot before entering the helper.
    InputsAndOutputMustBeRooted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelperEffects {
    pub allocates: bool,
    pub may_collect: bool,
    pub roots: RootEffect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureMode {
    /// Returns a non-zero status; output parameters remain unchanged.
    StatusWithoutOutputMutation,
    /// Returns a non-zero status; the context stores a diagnostic.
    StatusWithContextDiagnostic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeHelper {
    pub symbol: &'static str,
    /// Human-readable C ABI signature. Deliberately not a Rust type/layout.
    pub signature: &'static str,
    pub effects: HelperEffects,
    pub failure: FailureMode,
    pub phase: HelperPhase,
}

const PURE: HelperEffects = HelperEffects {
    allocates: false,
    may_collect: false,
    roots: RootEffect::None,
};

const CONTEXT_MUTATING: HelperEffects = HelperEffects {
    allocates: false,
    may_collect: false,
    roots: RootEffect::None,
};

const CONTEXT_ALLOCATING: HelperEffects = HelperEffects {
    allocates: true,
    may_collect: false,
    roots: RootEffect::None,
};
const HEAP_ALLOCATING: HelperEffects = HelperEffects {
    allocates: true,
    may_collect: false,
    roots: RootEffect::None,
};

/// Scalar helpers are exported by the standalone Rust cdylib. Proposed managed
/// aggregate helpers are not implemented/linkable.
pub const HELPERS: &[RuntimeHelper] = &[
    RuntimeHelper {
        symbol: "hl_cranelift_context_create",
        signature: "i32(u64 max_eval_steps, u64 max_heap_bytes, HlCraneliftContext **out_context)",
        effects: CONTEXT_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_context_destroy",
        signature: "i32(HlCraneliftContext *context)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_context_record_error",
        signature: "i32(HlCraneliftContext *context, i32 error_code)",
        effects: CONTEXT_MUTATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_context_consume_step",
        signature: "i32(HlCraneliftContext *context)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_context_last_error",
        signature: "i32(const HlCraneliftContext *context, uint8_t *message, size_t capacity, size_t *length, int32_t *error_code)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_print",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *value)",
        effects: CONTEXT_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_io_read_line",
        signature: "i32(HlCraneliftContext *context, HlCraneliftValue *out_value)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithContextDiagnostic,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_fs_read",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *path, HlCraneliftValue *out_value)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithContextDiagnostic,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_fs_write",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *path, const HlCraneliftValue *content, HlCraneliftValue *out_value)",
        effects: CONTEXT_MUTATING,
        failure: FailureMode::StatusWithContextDiagnostic,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_context_output_copy",
        signature: "i32(const HlCraneliftContext *context, uint8_t *out_bytes, size_t capacity, size_t *out_length)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_context_output_clear",
        signature: "i32(HlCraneliftContext *context)",
        effects: CONTEXT_MUTATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_value_truthy",
        signature: "i32(const HlCraneliftValue *value, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_value_equal",
        signature: "i32(const HlCraneliftValue *left, const HlCraneliftValue *right, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_number_add",
        signature: "i32(const HlCraneliftValue *left, const HlCraneliftValue *right, HlCraneliftValue *out)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_number_sub",
        signature: "i32(const HlCraneliftValue *left, const HlCraneliftValue *right, HlCraneliftValue *out)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_number_mul",
        signature: "i32(const HlCraneliftValue *left, const HlCraneliftValue *right, HlCraneliftValue *out)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_number_div",
        signature: "i32(const HlCraneliftValue *left, const HlCraneliftValue *right, HlCraneliftValue *out)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_string_new",
        signature: "i32(HlCraneliftContext *context, const uint8_t *bytes, size_t length, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_string_truthy",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *value, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_string_equal",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *left, const HlCraneliftValue *right, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_string_copy",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *value, uint8_t *out_bytes, size_t capacity, size_t *out_length)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_string_len",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *value, size_t *out_length)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_string_index",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *value, const HlCraneliftValue *index, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_array_new",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *items, size_t length, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_array_clone",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *array, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_array_len",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *array, size_t *out_length)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_array_truthy",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *array, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_array_get",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *array, const HlCraneliftValue *index, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_array_set",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *array, const HlCraneliftValue *index, const HlCraneliftValue *value)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_value_equal_context",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *left, const HlCraneliftValue *right, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_map_new",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftMapEntry *entries, size_t length, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_map_clone",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *map, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_map_len",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *map, size_t *out_length)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_map_truthy",
        signature: "i32(const HlCraneliftContext *context, const HlCraneliftValue *map, uint8_t *out_bool)",
        effects: PURE,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_map_get",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *map, const HlCraneliftValue *key, HlCraneliftValue *out)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
    RuntimeHelper {
        symbol: "hl_cranelift_map_set",
        signature: "i32(HlCraneliftContext *context, const HlCraneliftValue *map, const HlCraneliftValue *key, const HlCraneliftValue *value)",
        effects: HEAP_ALLOCATING,
        failure: FailureMode::StatusWithoutOutputMutation,
        phase: HelperPhase::ImplementedInRuntime,
    },
];

/// Managed values use context-local handles in the fixed C-compatible
/// HlCraneliftValue layout. The standalone runtime has concrete per-type
/// helpers (array_get/set, map_get/set and string_index); there is no generic
/// index helper or second aggregate runtime contract.
pub fn helper(symbol: &str) -> Option<&'static RuntimeHelper> {
    HELPERS.iter().find(|entry| entry.symbol == symbol)
}

#[cfg(test)]
mod tests {
    use super::{helper, FailureMode, HelperPhase, RootEffect, HELPERS};

    #[test]
    fn helper_symbols_are_unique_and_nonempty() {
        for (index, entry) in HELPERS.iter().enumerate() {
            assert!(!entry.symbol.is_empty());
            assert!(!entry.signature.is_empty());
            assert!(!HELPERS[..index].iter().any(|previous| previous.symbol == entry.symbol));
            assert!(matches!(entry.phase, HelperPhase::ImplementedInRuntime | HelperPhase::Proposed));
        }
    }

    #[test]
    fn allocating_helpers_declare_root_and_failure_contracts() {
        for entry in HELPERS.iter().filter(|entry| entry.effects.allocates && entry.effects.may_collect) {
            assert_eq!(entry.effects.roots, RootEffect::InputsAndOutputMustBeRooted);
            assert_eq!(entry.failure, FailureMode::StatusWithContextDiagnostic);
            assert_eq!(entry.phase, HelperPhase::Proposed);
        }
        for entry in HELPERS.iter().filter(|entry| entry.effects.allocates && !entry.effects.may_collect) {
            assert_eq!(entry.effects.roots, RootEffect::None);
            if matches!(entry.symbol, "hl_cranelift_io_read_line" | "hl_cranelift_fs_read") {
                assert_eq!(entry.failure, FailureMode::StatusWithContextDiagnostic);
            } else {
                assert_eq!(entry.failure, FailureMode::StatusWithoutOutputMutation);
            }
            assert_eq!(entry.phase, HelperPhase::ImplementedInRuntime);
        }
    }

    #[test]
    fn pure_helpers_are_implemented_without_gc_or_roots() {
        for entry in HELPERS.iter().filter(|entry| entry.phase == HelperPhase::ImplementedInRuntime && !entry.effects.allocates) {
            assert!(!entry.effects.allocates);
            assert!(!entry.effects.may_collect);
            assert_eq!(entry.effects.roots, RootEffect::None);
            if entry.symbol == "hl_cranelift_fs_write" {
                assert_eq!(entry.failure, FailureMode::StatusWithContextDiagnostic);
            } else {
                assert_eq!(entry.failure, FailureMode::StatusWithoutOutputMutation);
            }
        }
    }

    #[test]
    fn context_creation_is_non_collecting_and_has_no_managed_roots() {
        let entry = helper("hl_cranelift_context_create").unwrap();
        assert!(entry.effects.allocates);
        assert!(!entry.effects.may_collect);
        assert_eq!(entry.effects.roots, RootEffect::None);
        assert_eq!(entry.failure, FailureMode::StatusWithoutOutputMutation);
        assert_eq!(entry.phase, HelperPhase::ImplementedInRuntime);
    }

    #[test]
    fn lookup_returns_only_declared_proposals() {
        assert!(helper("hl_cranelift_value_truthy").is_some());
        assert!(helper("hl_not_a_runtime_helper").is_none());
    }
}
