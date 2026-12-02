//! Stable scalar value ABI for the experimental Cranelift runtime.
//! Number and Bool only: no managed pointers, allocation, collection, ownership,
//! or closure handles are represented here.

use core::mem::{align_of, offset_of, size_of};

pub const HL_VALUE_NUMBER: u32 = 1;
pub const HL_VALUE_BOOL: u32 = 2;
pub const HL_RUNTIME_OK: i32 = 0;
pub const HL_RUNTIME_NULL_POINTER: i32 = 1;
pub const HL_RUNTIME_UNSUPPORTED_TAG: i32 = 2;
pub const HL_RUNTIME_MALFORMED_VALUE: i32 = 3;
pub const HL_RUNTIME_DIVISION_BY_ZERO: i32 = 4;

/// C-compatible scalar. Number payloads are IEEE-754 f64 bits; Bool is 0 or 1.
/// Reserved flags must be zero.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlCraneliftValue {
    pub tag: u32,
    pub flags: u32,
    pub payload: u64,
}

impl HlCraneliftValue {
    pub const fn number(value: f64) -> Self {
        Self { tag: HL_VALUE_NUMBER, flags: 0, payload: value.to_bits() }
    }

    pub const fn boolean(value: bool) -> Self {
        Self { tag: HL_VALUE_BOOL, flags: 0, payload: value as u64 }
    }

    pub fn as_number(self) -> Option<f64> {
        (self.tag == HL_VALUE_NUMBER && self.flags == 0)
            .then(|| f64::from_bits(self.payload))
    }

    pub fn as_bool(self) -> Option<bool> {
        if self.tag != HL_VALUE_BOOL || self.flags != 0 || self.payload > 1 {
            return None;
        }
        Some(self.payload == 1)
    }
}

fn read_scalar(value: &HlCraneliftValue) -> Result<(), i32> {
    if value.flags != 0 {
        return Err(HL_RUNTIME_MALFORMED_VALUE);
    }
    match value.tag {
        HL_VALUE_NUMBER => Ok(()),
        HL_VALUE_BOOL if value.payload <= 1 => Ok(()),
        HL_VALUE_BOOL => Err(HL_RUNTIME_MALFORMED_VALUE),
        _ => Err(HL_RUNTIME_UNSUPPORTED_TAG),
    }
}

/// Matches Evaluator::as_bool for Number and Bool. NaN is truthy.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_value_truthy(
    value: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if value.is_null() || out_bool.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid readable/writable slots.
    let value = unsafe { *value };
    if let Err(status) = read_scalar(&value) {
        return status;
    }
    let result = match value.tag {
        HL_VALUE_NUMBER => f64::from_bits(value.payload) != 0.0,
        HL_VALUE_BOOL => value.payload == 1,
        _ => return HL_RUNTIME_UNSUPPORTED_TAG,
    };
    unsafe { *out_bool = u8::from(result) };
    HL_RUNTIME_OK
}

/// Number/Bool equality follows the interpreter's derived Value equality.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_value_equal(
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if left.is_null() || right.is_null() || out_bool.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid slots.
    let left = unsafe { *left };
    let right = unsafe { *right };
    if let Err(status) = read_scalar(&left) { return status; }
    if let Err(status) = read_scalar(&right) { return status; }
    let result = match (left.tag, right.tag) {
        (HL_VALUE_NUMBER, HL_VALUE_NUMBER) =>
            f64::from_bits(left.payload) == f64::from_bits(right.payload),
        (HL_VALUE_BOOL, HL_VALUE_BOOL) => left.payload == right.payload,
        _ => false,
    };
    unsafe { *out_bool = u8::from(result) };
    HL_RUNTIME_OK
}

fn number_binary(
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out: *mut HlCraneliftValue,
    operation: fn(f64, f64) -> f64,
) -> i32 {
    if left.is_null() || right.is_null() || out.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid slots.
    let left = unsafe { *left };
    let right = unsafe { *right };
    if left.tag != HL_VALUE_NUMBER || right.tag != HL_VALUE_NUMBER {
        return HL_RUNTIME_UNSUPPORTED_TAG;
    }
    if left.flags != 0 || right.flags != 0 {
        return HL_RUNTIME_MALFORMED_VALUE;
    }
    let result = HlCraneliftValue::number(
        operation(f64::from_bits(left.payload), f64::from_bits(right.payload))
    );
    unsafe { *out = result };
    HL_RUNTIME_OK
}

macro_rules! number_helper {
    ($name:ident, $operation:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(
            left: *const HlCraneliftValue,
            right: *const HlCraneliftValue,
            out: *mut HlCraneliftValue,
        ) -> i32 {
            number_binary(left, right, out, $operation)
        }
    };
}

number_helper!(hl_cranelift_number_add, |a, b| a + b);
number_helper!(hl_cranelift_number_sub, |a, b| a - b);
number_helper!(hl_cranelift_number_mul, |a, b| a * b);
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_number_div(
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out: *mut HlCraneliftValue,
) -> i32 {
    if left.is_null() || right.is_null() || out.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid slots.
    let left = unsafe { *left };
    let right = unsafe { *right };
    if left.tag != HL_VALUE_NUMBER || right.tag != HL_VALUE_NUMBER {
        return HL_RUNTIME_UNSUPPORTED_TAG;
    }
    if left.flags != 0 || right.flags != 0 {
        return HL_RUNTIME_MALFORMED_VALUE;
    }
    let denominator = f64::from_bits(right.payload);
    if denominator == 0.0 {
        return HL_RUNTIME_DIVISION_BY_ZERO;
    }
    let result = HlCraneliftValue::number(f64::from_bits(left.payload) / denominator);
    unsafe { *out = result };
    HL_RUNTIME_OK
}

const _: () = {
    assert!(size_of::<HlCraneliftValue>() == 16);
    assert!(align_of::<HlCraneliftValue>() == 8);
    assert!(offset_of!(HlCraneliftValue, tag) == 0);
    assert!(offset_of!(HlCraneliftValue, flags) == 4);
    assert!(offset_of!(HlCraneliftValue, payload) == 8);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_layout_is_fixed() {
        assert_eq!(size_of::<HlCraneliftValue>(), 16);
        assert_eq!(align_of::<HlCraneliftValue>(), 8);
        assert_eq!(offset_of!(HlCraneliftValue, tag), 0);
        assert_eq!(offset_of!(HlCraneliftValue, flags), 4);
        assert_eq!(offset_of!(HlCraneliftValue, payload), 8);
    }

    #[test]
    fn truthiness_matches_interpreter_scalar_rules() {
        for (value, expected) in [
            (HlCraneliftValue::number(0.0), 0),
            (HlCraneliftValue::number(-0.0), 0),
            (HlCraneliftValue::number(2.0), 1),
            (HlCraneliftValue::number(f64::NAN), 1),
            (HlCraneliftValue::boolean(false), 0),
            (HlCraneliftValue::boolean(true), 1),
        ] {
            let mut actual = 9;
            assert_eq!(hl_cranelift_value_truthy(&value, &mut actual), HL_RUNTIME_OK);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn equality_matches_number_and_boolean_semantics() {
        let cases = [
            (HlCraneliftValue::number(2.0), HlCraneliftValue::number(2.0), 1),
            (HlCraneliftValue::number(0.0), HlCraneliftValue::number(-0.0), 1),
            (HlCraneliftValue::number(f64::NAN), HlCraneliftValue::number(f64::NAN), 0),
            (HlCraneliftValue::boolean(true), HlCraneliftValue::boolean(true), 1),
            (HlCraneliftValue::boolean(true), HlCraneliftValue::boolean(false), 0),
            (HlCraneliftValue::boolean(true), HlCraneliftValue::number(1.0), 0),
        ];
        for (left, right, expected) in cases {
            let mut actual = 9;
            assert_eq!(hl_cranelift_value_equal(&left, &right, &mut actual), HL_RUNTIME_OK);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn number_arithmetic_writes_typed_results() {
        let left = HlCraneliftValue::number(6.0);
        let right = HlCraneliftValue::number(7.0);
        let mut out = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_number_add(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(13.0));
        assert_eq!(hl_cranelift_number_sub(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(-1.0));
        assert_eq!(hl_cranelift_number_mul(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(42.0));
        assert_eq!(hl_cranelift_number_div(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(6.0 / 7.0));

        let zero = HlCraneliftValue::number(-0.0);
        let before = out;
        assert_eq!(hl_cranelift_number_div(&left, &zero, &mut out), HL_RUNTIME_DIVISION_BY_ZERO);
        assert_eq!(out, before);
    }

    #[test]
    fn failures_leave_output_unchanged() {
        let boolean = HlCraneliftValue::boolean(true);
        let number = HlCraneliftValue::number(1.0);
        let mut output = HlCraneliftValue::number(123.0);
        let before = output;
        assert_eq!(hl_cranelift_number_add(&boolean, &number, &mut output), HL_RUNTIME_UNSUPPORTED_TAG);
        assert_eq!(output, before);

        let malformed = HlCraneliftValue { tag: HL_VALUE_BOOL, flags: 0, payload: 2 };
        let mut truth = 77;
        assert_eq!(hl_cranelift_value_truthy(&malformed, &mut truth), HL_RUNTIME_MALFORMED_VALUE);
        assert_eq!(truth, 77);
    }

    #[test]
    fn null_pointers_are_reported_without_mutation() {
        let mut output = 55;
        assert_eq!(hl_cranelift_value_truthy(core::ptr::null(), &mut output), HL_RUNTIME_NULL_POINTER);
        assert_eq!(output, 55);
    }
}
