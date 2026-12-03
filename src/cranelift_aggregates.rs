//! Minimal HIR aggregate lowering for Cranelift.
//!
//! Initial vertical slices: `Length(Array(Number|Bool literals))` and
//! `Length(String(literal))`. Generated entries receive the opaque runtime
//! context and a caller-owned usize output slot, return runtime status codes
//! unchanged, and never fabricate a length. These remain isolated emitters,
//! not a CLI backend.

use std::path::Path;

use crate::hir::{ExprKind, Expression};
use crate::cranelift_typed::{lower_expression, ValueType, Values};
use cranelift_codegen::ir::{
    types, AbiParam, BlockArg, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

fn scalar_literal(expression: &Expression) -> Result<(u32, u64), String> {
    match &expression.kind {
        ExprKind::Number(value) if value.is_finite() => Ok((1, value.to_bits())),
        ExprKind::Number(_) => Err("NaN e infinito no están soportados en arrays Cranelift".into()),
        ExprKind::Bool(value) => Ok((2, u64::from(*value))),
        _ => Err("La primera fase de arrays Cranelift admite solo literales number/bool".into()),
    }
}

fn return_on_error(builder: &mut FunctionBuilder<'_>, status: cranelift_codegen::ir::Value) {
    let zero = builder.ins().iconst(types::I32, 0);
    let succeeded = builder.ins().icmp(
        cranelift_codegen::ir::condcodes::IntCC::Equal,
        status,
        zero,
    );
    let success = builder.create_block();
    let failure = builder.create_block();
    builder.append_block_param(failure, types::I32);
    builder.ins().brif(succeeded, success, &[], failure, &[BlockArg::Value(status)]);
    builder.switch_to_block(failure);
    builder.seal_block(failure);
    let failure_status = builder.block_params(failure)[0];
    builder.ins().return_(&[failure_status]);
    builder.switch_to_block(success);
    builder.seal_block(success);
}

/// Emit `hl_entry(context, out_length) -> status` for HIR
/// `Length(Array([Number|Bool literals]))`.
pub fn emit_array_length_object(expression: &Expression, output: &Path) -> Result<(), String> {
    let ExprKind::Length(target) = &expression.kind else {
        return Err("La expresión raíz debe ser Length(Array(...))".into());
    };
    let ExprKind::Array(items) = &target.kind else {
        return Err("Length debe recibir un Array literal en esta fase".into());
    };
    let literals = items.iter().map(scalar_literal).collect::<Result<Vec<_>, _>>()?;

    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
    let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(
        isa,
        b"hacklang-cranelift-hir-aggregate",
        default_libcall_names(),
    ).map_err(|error| error.to_string())?;
    let mut module = ObjectModule::new(object_builder);
    let pointer = module.target_config().pointer_type();

    let mut array_new_signature = module.make_signature();
    array_new_signature.params.extend([
        AbiParam::new(pointer),
        AbiParam::new(pointer),
        AbiParam::new(pointer),
        AbiParam::new(pointer),
    ]);
    array_new_signature.returns.push(AbiParam::new(types::I32));
    let array_new = module.declare_function(
        "hl_cranelift_array_new",
        Linkage::Import,
        &array_new_signature,
    ).map_err(|error| error.to_string())?;

    let mut array_len_signature = module.make_signature();
    array_len_signature.params.extend([
        AbiParam::new(pointer),
        AbiParam::new(pointer),
        AbiParam::new(pointer),
    ]);
    array_len_signature.returns.push(AbiParam::new(types::I32));
    let array_len = module.declare_function(
        "hl_cranelift_array_len",
        Linkage::Import,
        &array_len_signature,
    ).map_err(|error| error.to_string())?;

    let mut entry_signature = module.make_signature();
    entry_signature.params.extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
    entry_signature.returns.push(AbiParam::new(types::I32));
    let entry = module.declare_function("hl_entry", Linkage::Export, &entry_signature)
        .map_err(|error| error.to_string())?;

    let frontend_config = module.target_config();
    let mut context = module.make_context();
    context.func.signature = entry_signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let block = builder.create_block();
        builder.append_block_params_for_function_params(block);
        builder.switch_to_block(block);
        builder.seal_block(block);
        let params = builder.block_params(block).to_vec();
        let runtime_context = params[0];
        let output_length = params[1];

        let array_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot, 16, 3,
        ));
        let array_pointer = builder.ins().stack_addr(pointer, array_slot, 0);
        let length_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot, 8, 3,
        ));
        let length_pointer = builder.ins().stack_addr(pointer, length_slot, 0);

        let items_pointer = if literals.is_empty() {
            builder.ins().iconst(pointer, 0)
        } else {
            let bytes = u32::try_from(literals.len().checked_mul(16)
                .ok_or("Array literal demasiado grande")?)
                .map_err(|_| "Array literal demasiado grande")?;
            let items_slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot, bytes, 3,
            ));
            let base = builder.ins().stack_addr(pointer, items_slot, 0);
            for (index, (tag, payload)) in literals.iter().enumerate() {
                let offset = i32::try_from(index * 16).map_err(|_| "Array literal demasiado grande")?;
                let tag_value = builder.ins().iconst(types::I32, i64::from(*tag));
                let flags_value = builder.ins().iconst(types::I32, 0);
                let payload_value = builder.ins().iconst(types::I64, *payload as i64);
                builder.ins().store(MemFlagsData::new(), tag_value, base, offset);
                builder.ins().store(MemFlagsData::new(), flags_value, base, offset + 4);
                builder.ins().store(MemFlagsData::new(), payload_value, base, offset + 8);
            }
            base
        };

        let item_count = builder.ins().iconst(pointer, literals.len() as i64);
        let new_ref = module.declare_func_in_func(array_new, builder.func);
        let call = builder.ins().call(
            new_ref,
            &[runtime_context, items_pointer, item_count, array_pointer],
        );
        let new_status = builder.inst_results(call)[0];
        return_on_error(&mut builder, new_status);

        let len_ref = module.declare_func_in_func(array_len, builder.func);
        let call = builder.ins().call(
            len_ref,
            &[runtime_context, array_pointer, length_pointer],
        );
        let len_status = builder.inst_results(call)[0];
        return_on_error(&mut builder, len_status);

        let length = builder.ins().load(pointer, MemFlagsData::new(), length_pointer, 0);
        builder.ins().store(MemFlagsData::new(), length, output_length, 0);
        let ok = builder.ins().iconst(types::I32, 0);
        builder.ins().return_(&[ok]);
        builder.finalize(frontend_config);
    }
    module.define_function(entry, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let object = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, object)
        .map_err(|error| format!("No se pudo escribir el objeto Cranelift: {error}"))
}


/// Emit `hl_entry(context, out_length) -> status` for HIR
/// `Length(String(literal))`. The runtime counts Unicode scalar values,
/// not UTF-8 bytes, matching the interpreter's string semantics.
pub fn emit_string_length_object(expression: &Expression, output: &Path) -> Result<(), String> {
    let ExprKind::Length(target) = &expression.kind else {
        return Err("La expresión raíz debe ser Length(String(...))".into());
    };
    let ExprKind::String(value) = &target.kind else {
        return Err("Length debe recibir un String literal en esta fase".into());
    };
    let bytes = value.as_bytes();

    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
    let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(
        isa, b"hacklang-cranelift-hir-string", default_libcall_names(),
    ).map_err(|error| error.to_string())?;
    let mut module = ObjectModule::new(object_builder);
    let pointer = module.target_config().pointer_type();

    let mut string_new_signature = module.make_signature();
    string_new_signature.params.extend([
        AbiParam::new(pointer), AbiParam::new(pointer),
        AbiParam::new(pointer), AbiParam::new(pointer),
    ]);
    string_new_signature.returns.push(AbiParam::new(types::I32));
    let string_new = module.declare_function(
        "hl_cranelift_string_new", Linkage::Import, &string_new_signature,
    ).map_err(|error| error.to_string())?;

    let mut string_len_signature = module.make_signature();
    string_len_signature.params.extend([
        AbiParam::new(pointer), AbiParam::new(pointer), AbiParam::new(pointer),
    ]);
    string_len_signature.returns.push(AbiParam::new(types::I32));
    let string_len = module.declare_function(
        "hl_cranelift_string_len", Linkage::Import, &string_len_signature,
    ).map_err(|error| error.to_string())?;

    let mut entry_signature = module.make_signature();
    entry_signature.params.extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
    entry_signature.returns.push(AbiParam::new(types::I32));
    let entry = module.declare_function("hl_entry", Linkage::Export, &entry_signature)
        .map_err(|error| error.to_string())?;

    let frontend_config = module.target_config();
    let mut context = module.make_context();
    context.func.signature = entry_signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let block = builder.create_block();
        builder.append_block_params_for_function_params(block);
        builder.switch_to_block(block);
        builder.seal_block(block);
        let params = builder.block_params(block).to_vec();
        let runtime_context = params[0];
        let output_length = params[1];

        let value_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot, 16, 3,
        ));
        let value_pointer = builder.ins().stack_addr(pointer, value_slot, 0);
        let length_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot, 8, 3,
        ));
        let length_pointer = builder.ins().stack_addr(pointer, length_slot, 0);

        let bytes_pointer = if bytes.is_empty() {
            builder.ins().iconst(pointer, 0)
        } else {
            let slot_size = u32::try_from(bytes.len()).map_err(|_| "String literal demasiado grande")?;
            let bytes_slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot, slot_size, 3,
            ));
            let base = builder.ins().stack_addr(pointer, bytes_slot, 0);
            for (index, byte) in bytes.iter().enumerate() {
                let offset = i32::try_from(index).map_err(|_| "String literal demasiado grande")?;
                let value = builder.ins().iconst(types::I8, i64::from(*byte));
                builder.ins().store(MemFlagsData::new(), value, base, offset);
            }
            base
        };

        let byte_count = builder.ins().iconst(pointer, bytes.len() as i64);
        let new_ref = module.declare_func_in_func(string_new, builder.func);
        let call = builder.ins().call(
            new_ref, &[runtime_context, bytes_pointer, byte_count, value_pointer],
        );
        let status = builder.inst_results(call)[0];
        return_on_error(&mut builder, status);

        let len_ref = module.declare_func_in_func(string_len, builder.func);
        let call = builder.ins().call(len_ref, &[runtime_context, value_pointer, length_pointer]);
        let status = builder.inst_results(call)[0];
        return_on_error(&mut builder, status);

        let length = builder.ins().load(pointer, MemFlagsData::new(), length_pointer, 0);
        builder.ins().store(MemFlagsData::new(), length, output_length, 0);
        let ok = builder.ins().iconst(types::I32, 0);
        builder.ins().return_(&[ok]);
        builder.finalize(frontend_config);
    }
    module.define_function(entry, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let object = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, object)
        .map_err(|error| format!("No se pudo escribir el objeto Cranelift: {error}"))
}

/// Emit \`hl_entry(context, out_value) -> status\` for HIR
/// \`Index(Array([Number|Bool literals]), Number(literal))\`.
pub fn emit_array_index_object(expression: &Expression, output: &Path) -> Result<(), String> {
    let ExprKind::Index { target, index } = &expression.kind else {
        return Err("La expresión raíz debe ser Index(Array(...), Number(...))".into());
    };
    let ExprKind::Array(items) = &target.kind else {
        return Err("La indexación Cranelift inicial requiere un Array literal".into());
    };
    let literals = items.iter().map(scalar_literal).collect::<Result<Vec<_>, _>>()?;
    // Preserve the early diagnostic for invalid literal indices, while
    // allowing computed numeric expressions to be checked by the runtime.
    if let ExprKind::Number(index_value) = &index.kind {
        if !index_value.is_finite() || *index_value < 0.0 || index_value.fract() != 0.0
            || *index_value >= (usize::MAX as f64)
        {
            return Err("El índice debe ser un entero no negativo representable".into());
        }
    }

    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
    let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(
        isa, b"hacklang-cranelift-array-index", default_libcall_names(),
    ).map_err(|error| error.to_string())?;
    let mut module = ObjectModule::new(object_builder);
    let pointer = module.target_config().pointer_type();

    let mut array_new_signature = module.make_signature();
    array_new_signature.params.extend([
        AbiParam::new(pointer), AbiParam::new(pointer),
        AbiParam::new(pointer), AbiParam::new(pointer),
    ]);
    array_new_signature.returns.push(AbiParam::new(types::I32));
    let array_new = module.declare_function(
        "hl_cranelift_array_new", Linkage::Import, &array_new_signature,
    ).map_err(|error| error.to_string())?;

    let mut array_get_signature = module.make_signature();
    array_get_signature.params.extend([
        AbiParam::new(pointer), AbiParam::new(pointer),
        AbiParam::new(pointer), AbiParam::new(pointer),
    ]);
    array_get_signature.returns.push(AbiParam::new(types::I32));
    let array_get = module.declare_function(
        "hl_cranelift_array_get", Linkage::Import, &array_get_signature,
    ).map_err(|error| error.to_string())?;

    let mut entry_signature = module.make_signature();
    entry_signature.params.extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
    entry_signature.returns.push(AbiParam::new(types::I32));
    let entry = module.declare_function("hl_entry", Linkage::Export, &entry_signature)
        .map_err(|error| error.to_string())?;

    let frontend_config = module.target_config();
    let mut context = module.make_context();
    context.func.signature = entry_signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let block = builder.create_block();
        builder.append_block_params_for_function_params(block);
        builder.switch_to_block(block);
        builder.seal_block(block);
        let params = builder.block_params(block).to_vec();
        let runtime_context = params[0];
        let output_value = params[1];

        let array_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot, 16, 3,
        ));
        let array_pointer = builder.ins().stack_addr(pointer, array_slot, 0);
        let index_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot, 16, 3,
        ));
        let index_pointer = builder.ins().stack_addr(pointer, index_slot, 0);
        let items_pointer = if literals.is_empty() {
            builder.ins().iconst(pointer, 0)
        } else {
            let bytes = u32::try_from(literals.len().checked_mul(16)
                .ok_or("Array literal demasiado grande")?)
                .map_err(|_| "Array literal demasiado grande")?;
            let items_slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot, bytes, 3,
            ));
            let base = builder.ins().stack_addr(pointer, items_slot, 0);
            for (position, (tag, payload)) in literals.iter().enumerate() {
                let offset = i32::try_from(position * 16)
                    .map_err(|_| "Array literal demasiado grande")?;
                let tag_value = builder.ins().iconst(types::I32, i64::from(*tag));
                let flags_value = builder.ins().iconst(types::I32, 0);
                let payload_value = builder.ins().iconst(types::I64, *payload as i64);
                builder.ins().store(MemFlagsData::new(), tag_value, base, offset);
                builder.ins().store(MemFlagsData::new(), flags_value, base, offset + 4);
                builder.ins().store(MemFlagsData::new(), payload_value, base, offset + 8);
            }
            base
        };
        let item_count = builder.ins().iconst(pointer, literals.len() as i64);
        let new_ref = module.declare_func_in_func(array_new, builder.func);
        let call = builder.ins().call(
            new_ref, &[runtime_context, items_pointer, item_count, array_pointer],
        );
        let status = builder.inst_results(call)[0];
        return_on_error(&mut builder, status);

        let lowered_index = lower_expression(&mut builder, index, &Values::new())?;
        if lowered_index.ty != ValueType::Number {
            return Err("El índice Cranelift debe producir number".into());
        }
        let tag = builder.ins().iconst(types::I32, 1);
        let flags = builder.ins().iconst(types::I32, 0);
        let index_bits = builder.ins().bitcast(
            types::I64,
            MemFlagsData::new(),
            lowered_index.value,
        );
        builder.ins().store(MemFlagsData::new(), tag, index_pointer, 0);
        builder.ins().store(MemFlagsData::new(), flags, index_pointer, 4);
        builder.ins().store(MemFlagsData::new(), index_bits, index_pointer, 8);

        let get_ref = module.declare_func_in_func(array_get, builder.func);
        let call = builder.ins().call(
            get_ref, &[runtime_context, array_pointer, index_pointer, output_value],
        );
        let status = builder.inst_results(call)[0];
        builder.ins().return_(&[status]);
        builder.finalize(frontend_config);
    }
    module.define_function(entry, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let object = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, object)
        .map_err(|error| format!("No se pudo escribir el objeto Cranelift: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{emit_array_index_object, emit_array_length_object};
    use crate::hir::{ExprId, ExprKind, Expression};

    #[test]
    fn emits_array_length_hir_object_with_runtime_helpers() {
        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Length(Box::new(Expression {
                id: ExprId(1),
                kind: ExprKind::Array(vec![
                    Expression { id: ExprId(0), kind: ExprKind::Number(3.0) },
                    Expression { id: ExprId(3), kind: ExprKind::Bool(true) },
                ]),
            })),
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-array-length-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_array_length_object(&expression, &path).expect("emit aggregate HIR object");
        let bytes = std::fs::read(&path).expect("read aggregate object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove aggregate object");
    }

    #[test]
    fn emits_string_length_hir_object_with_runtime_helpers() {
        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Length(Box::new(Expression {
                id: ExprId(1), kind: ExprKind::String("aé🙂".into()),
            })),
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-string-length-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        super::emit_string_length_object(&expression, &path).expect("emit string HIR object");
        let bytes = std::fs::read(&path).expect("read string object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove string object");
    }

    #[test]
    fn rejects_non_string_length_target_without_emitting_object() {
        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Length(Box::new(Expression {
                id: ExprId(1), kind: ExprKind::Number(7.0),
            })),
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-string-invalid-{}.o", std::process::id()
        ));
        assert!(super::emit_string_length_object(&expression, &path)
            .expect_err("number length is not supported")
            .contains("String literal"));
        assert!(!path.exists());
    }

    #[test]
    fn rejects_non_literal_array_items_without_emitting_object() {
        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Length(Box::new(Expression {
                id: ExprId(1),
                kind: ExprKind::Array(vec![Expression {
                    id: ExprId(0),
                    kind: ExprKind::String("unsupported".into()),
                }]),
            })),
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-array-invalid-{}.o", std::process::id()
        ));
        assert!(emit_array_length_object(&expression, &path)
            .expect_err("string lowering is not part of this increment")
            .contains("solo literales number/bool"));
        assert!(!path.exists());
    }
    #[test]
    fn emits_array_index_hir_object_with_runtime_helpers() {
        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Index {
                target: Box::new(Expression {
                    id: ExprId(1),
                    kind: ExprKind::Array(vec![
                        Expression { id: ExprId(0), kind: ExprKind::Number(3.0) },
                        Expression { id: ExprId(3), kind: ExprKind::Bool(true) },
                    ]),
                }),
                index: Box::new(Expression { id: ExprId(4), kind: ExprKind::Number(1.0) }),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-array-index-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_array_index_object(&expression, &path).expect("emit array-index HIR object");
        let bytes = std::fs::read(&path).expect("read array-index object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove array-index object");
    }

    #[test]
    fn emits_array_index_object_with_computed_numeric_index() {
        let expression = Expression {
            id: ExprId(5),
            kind: ExprKind::Index {
                target: Box::new(Expression {
                    id: ExprId(1),
                    kind: ExprKind::Array(vec![
                        Expression { id: ExprId(0), kind: ExprKind::Number(10.0) },
                        Expression { id: ExprId(2), kind: ExprKind::Number(20.0) },
                        Expression { id: ExprId(3), kind: ExprKind::Number(30.0) },
                    ]),
                }),
                index: Box::new(Expression {
                    id: ExprId(4),
                    kind: ExprKind::Binary {
                        op: crate::hir::BinaryOp::Sub,
                        left: Box::new(Expression { id: ExprId(6), kind: ExprKind::Number(2.0) }),
                        right: Box::new(Expression { id: ExprId(7), kind: ExprKind::Number(1.0) }),
                    },
                }),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-array-index-computed-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_array_index_object(&expression, &path)
            .expect("emit array-index object with computed numeric index");
        let bytes = std::fs::read(&path).expect("read computed-index object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\\x7fELF"));
        std::fs::remove_file(path).expect("remove computed-index object");
    }

    #[test]
    fn rejects_non_integer_array_index_without_emitting_object() {
        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Index {
                target: Box::new(Expression { id: ExprId(1), kind: ExprKind::Array(vec![]) }),
                index: Box::new(Expression { id: ExprId(3), kind: ExprKind::Number(-1.0) }),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-array-index-invalid-{}.o", std::process::id()
        ));
        assert!(emit_array_index_object(&expression, &path)
            .expect_err("negative index must be rejected")
            .contains("entero no negativo"));
        assert!(!path.exists());
    }

}
