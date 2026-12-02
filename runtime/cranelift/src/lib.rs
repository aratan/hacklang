//! Standalone shared runtime artifact for Cranelift-generated native code.
//! The implementation is shared with the main hl crate to avoid ABI drift.

#[path = "../../../src/cranelift_runtime_value.rs"]
mod runtime_value;

pub use runtime_value::*;
