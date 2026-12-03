//! Standalone shared runtime artifact for Cranelift-generated native code.
//! The implementation is shared with the main hl crate to avoid ABI drift.

#[path = "../../../src/stdlib_io.rs"]
mod stdlib_io;

#[path = "../../../src/stdlib_fs.rs"]
mod stdlib_fs;

#[path = "../../../src/cranelift_runtime_value.rs"]
mod runtime_value;

pub use runtime_value::*;

#[cfg(test)]
mod runtime_contract_tests {
    use super::*;

    #[test]
    fn duplicate_map_keys_update_only_the_first_entry() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut context), HL_RUNTIME_OK);

        let key_bytes = b"duplicate";
        let mut key = HlCraneliftValue::boolean(false);
        assert_eq!(
            hl_cranelift_string_new(context, key_bytes.as_ptr(), key_bytes.len(), &mut key),
            HL_RUNTIME_OK
        );

        let entries = [
            HlCraneliftMapEntry { key, value: HlCraneliftValue::number(1.0) },
            HlCraneliftMapEntry { key, value: HlCraneliftValue::number(2.0) },
        ];
        let mut map = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_new(context, entries.as_ptr(), entries.len(), &mut map), HL_RUNTIME_OK);

        let replacement = HlCraneliftValue::number(9.0);
        assert_eq!(hl_cranelift_map_set(context, &map, &key, &replacement), HL_RUNTIME_OK);

        let mut length = 0usize;
        assert_eq!(hl_cranelift_map_len(context, &map, &mut length), HL_RUNTIME_OK);
        assert_eq!(length, 2, "updating a duplicate key must not append or remove entries");

        let mut first_match = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_get(context, &map, &key, &mut first_match), HL_RUNTIME_OK);
        assert_eq!(first_match.as_number(), Some(9.0));

        let expected_entries = [
            HlCraneliftMapEntry { key, value: HlCraneliftValue::number(9.0) },
            HlCraneliftMapEntry { key, value: HlCraneliftValue::number(2.0) },
        ];
        let mut expected = HlCraneliftValue::boolean(false);
        assert_eq!(
            hl_cranelift_map_new(context, expected_entries.as_ptr(), expected_entries.len(), &mut expected),
            HL_RUNTIME_OK
        );
        let mut matches_expected = 0u8;
        assert_eq!(
            hl_cranelift_value_equal_context(context, &map, &expected, &mut matches_expected),
            HL_RUNTIME_OK
        );
        assert_eq!(matches_expected, 1, "the second duplicate entry must remain unchanged");

        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn empty_map_and_array_are_truthy_like_the_interpreter() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut context), HL_RUNTIME_OK);

        let mut array = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_new(context, core::ptr::null(), 0, &mut array), HL_RUNTIME_OK);
        let mut map = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_new(context, core::ptr::null(), 0, &mut map), HL_RUNTIME_OK);

        let mut array_truthy = 0u8;
        let mut map_truthy = 0u8;
        assert_eq!(hl_cranelift_array_truthy(context, &array, &mut array_truthy), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_map_truthy(context, &map, &mut map_truthy), HL_RUNTIME_OK);
        assert_eq!(array_truthy, 1);
        assert_eq!(map_truthy, 1);

        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }
    #[test]
    fn generated_function_errors_are_sticky_and_retrievable() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut context), HL_RUNTIME_OK);

        assert_eq!(hl_cranelift_context_record_error(context, HL_RUNTIME_OUT_OF_BOUNDS), HL_RUNTIME_OUT_OF_BOUNDS);
        assert_eq!(hl_cranelift_context_record_error(context, HL_RUNTIME_INVALID_INDEX), HL_RUNTIME_OUT_OF_BOUNDS);

        let mut message = [0u8; 128];
        let mut length = 0usize;
        let mut code = HL_RUNTIME_OK;
        assert_eq!(
            hl_cranelift_context_last_error(context, message.as_mut_ptr(), message.len(), &mut length, &mut code),
            HL_RUNTIME_OK
        );
        assert_eq!(code, HL_RUNTIME_OUT_OF_BOUNDS);
        assert!(length > 0);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

}
