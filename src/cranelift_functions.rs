//! Isolated Cranelift lowering for numeric/boolean functions and non-escaping
//! lexical closures. Every generated function receives a hidden runtime-context
//! pointer before capture cells and user parameters. Captured bindings use shared
//! activation-local stack cells;
//! closures cannot escape their creating activation in this first increment.
//! This remains isolated from `hl build` and the product C backend.

use std::{collections::{HashMap, HashSet}, path::Path};

use crate::{
    hir::{BinaryOp, BindingId, Builtin, ExprKind, Expression, FunctionId, Program, StmtKind, Statement},
    memory::{self, ActivationBindingSlot, MemoryPlan},
};
use crate::cranelift_typed::{TypedValue, ValueType, Values};
use crate::cranelift_control::{lower_statements_with, LoopBlocks};
use cranelift_codegen::ir::{condcodes::FloatCC, types, AbiParam, BlockArg, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};


#[derive(Clone, Copy)]
struct RuntimeFunctionRefs {
    array_new: cranelift_codegen::ir::FuncRef,
    array_clone: cranelift_codegen::ir::FuncRef,
    array_len: cranelift_codegen::ir::FuncRef,
    array_get: cranelift_codegen::ir::FuncRef,
    array_set: cranelift_codegen::ir::FuncRef,
    string_new: cranelift_codegen::ir::FuncRef,
    string_len: cranelift_codegen::ir::FuncRef,
    string_index: cranelift_codegen::ir::FuncRef,
    map_new: cranelift_codegen::ir::FuncRef,
    map_clone: cranelift_codegen::ir::FuncRef,
    map_len: cranelift_codegen::ir::FuncRef,
    map_get: cranelift_codegen::ir::FuncRef,
    map_set: cranelift_codegen::ir::FuncRef,
    record_error: cranelift_codegen::ir::FuncRef,
    print: cranelift_codegen::ir::FuncRef,
    io_read_line: cranelift_codegen::ir::FuncRef,
    fs_read: cranelift_codegen::ir::FuncRef,
    fs_write: cranelift_codegen::ir::FuncRef,
}

fn record_runtime_status(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    status: cranelift_codegen::ir::Value,
    helpers: &RuntimeFunctionRefs,
) {
    // The context keeps the first failure. Calling this on success is harmless.
    builder.ins().call(helpers.record_error, &[runtime_context, status]);
}

fn lower_print_value(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    value: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<(), String> {
    let value_pointer = match value.ty {
        ValueType::Number | ValueType::Bool => {
            let slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let pointer = builder.ins().stack_addr(pointer_type, slot, 0);
            let tag = match value.ty { ValueType::Number => 1, ValueType::Bool => 2, _ => unreachable!() };
            let tag_value = builder.ins().iconst(types::I32, tag);
            let flags = builder.ins().iconst(types::I32, 0);
            let payload = match value.ty {
                ValueType::Number => builder.ins().bitcast(types::I64, MemFlagsData::new(), value.value),
                ValueType::Bool => builder.ins().uextend(types::I64, value.value),
                _ => unreachable!(),
            };
            builder.ins().store(MemFlagsData::new(), tag_value, pointer, 0);
            builder.ins().store(MemFlagsData::new(), flags, pointer, 4);
            builder.ins().store(MemFlagsData::new(), payload, pointer, 8);
            pointer
        }
        ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String |
        ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => value.value,
    };
    let call = builder.ins().call(helpers.print, &[runtime_context, value_pointer]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    Ok(())
}

fn lower_array_literal(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    items: &[Expression],
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    let mut literals = Vec::with_capacity(items.len());
    let mut element_type = None;
    for item in items {
        let (tag, payload, ty) = match &item.kind {
            ExprKind::Number(value) if value.is_finite() => (1u32, value.to_bits(), ValueType::Number),
            ExprKind::Number(_) => return Err("NaN e infinito no están soportados en arrays Cranelift".into()),
            ExprKind::Bool(value) => (2u32, u64::from(*value), ValueType::Bool),
            _ => return Err("Los arrays locales Cranelift admiten inicialmente literales number/bool".into()),
        };
        if element_type.is_some_and(|previous| previous != ty) {
            return Err("Los arrays locales Cranelift deben ser homogéneos".into());
        }
        element_type = Some(ty);
        literals.push((tag, payload));
    }
    let array_type = match element_type.unwrap_or(ValueType::Number) {
        ValueType::Number => ValueType::ArrayNumber,
        ValueType::Bool => ValueType::ArrayBool,
        _ => unreachable!(),
    };

    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let init_tag = builder.ins().iconst(types::I32, 4);
    builder.ins().store(MemFlagsData::new(), init_tag, output, 0);
    let init_flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), init_flags, output, 4);
    let init_payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), init_payload, output, 8);

    let items_pointer = if literals.is_empty() {
        builder.ins().iconst(pointer_type, 0)
    } else {
        let byte_count = literals.len().checked_mul(16).and_then(|n| u32::try_from(n).ok())
            .ok_or("Array literal demasiado grande")?;
        let items_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, byte_count, 3));
        let base = builder.ins().stack_addr(pointer_type, items_slot, 0);
        for (index, (tag, payload)) in literals.iter().enumerate() {
            let offset = i32::try_from(index.checked_mul(16).ok_or("Array literal demasiado grande")?)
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
    let length = builder.ins().iconst(pointer_type, literals.len() as i64);
    let call = builder.ins().call(helpers.array_new, &[runtime_context, items_pointer, length, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    Ok(TypedValue { value: output, ty: array_type })
}

fn clone_array_value(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    source: cranelift_codegen::ir::Value,
    ty: ValueType,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> TypedValue {
    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let init_tag = builder.ins().iconst(types::I32, 4);
    builder.ins().store(MemFlagsData::new(), init_tag, output, 0);
    let init_flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), init_flags, output, 4);
    let init_payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), init_payload, output, 8);
    let call = builder.ins().call(helpers.array_clone, &[runtime_context, source, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    TypedValue { value: output, ty }
}

fn lower_array_length(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    array: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    if !matches!(array.ty, ValueType::ArrayNumber | ValueType::ArrayBool) {
        return Err("len() requiere un array local number/bool".into());
    }
    let length_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let length_pointer = builder.ins().stack_addr(pointer_type, length_slot, 0);
    let zero_length = builder.ins().iconst(pointer_type, 0);
    builder.ins().store(MemFlagsData::new(), zero_length, length_pointer, 0);
    let call = builder.ins().call(helpers.array_len, &[runtime_context, array.value, length_pointer]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    let length = builder.ins().load(pointer_type, MemFlagsData::new(), length_pointer, 0);
    let value = builder.ins().fcvt_from_uint(types::F64, length);
    Ok(TypedValue { value, ty: ValueType::Number })
}

fn lower_array_index(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    array: TypedValue,
    index: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    let result_type = match array.ty {
        ValueType::ArrayNumber => ValueType::Number,
        ValueType::ArrayBool => ValueType::Bool,
        _ => return Err("La indexación requiere un array local number/bool".into()),
    };
    if index.ty != ValueType::Number {
        return Err("El índice Cranelift debe ser number".into());
    }
    let index_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let index_pointer = builder.ins().stack_addr(pointer_type, index_slot, 0);
    let index_tag = builder.ins().iconst(types::I32, 1);
    builder.ins().store(MemFlagsData::new(), index_tag, index_pointer, 0);
    let index_flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), index_flags, index_pointer, 4);
    let index_bits = builder.ins().bitcast(types::I64, MemFlagsData::new(), index.value);
    builder.ins().store(MemFlagsData::new(), index_bits, index_pointer, 8);

    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let tag = if result_type == ValueType::Number { 1 } else { 2 };
    let output_tag = builder.ins().iconst(types::I32, tag);
    builder.ins().store(MemFlagsData::new(), output_tag, output, 0);
    let init_flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), init_flags, output, 4);
    let init_payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), init_payload, output, 8);
    let call = builder.ins().call(helpers.array_get, &[runtime_context, array.value, index_pointer, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    let payload = builder.ins().load(types::I64, MemFlagsData::new(), output, 8);
    let value = match result_type {
        ValueType::Number => builder.ins().bitcast(types::F64, MemFlagsData::new(), payload),
        ValueType::Bool => builder.ins().ireduce(types::I8, payload),
        _ => unreachable!(),
    };
    Ok(TypedValue { value, ty: result_type })
}



fn lower_string_literal(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    value: &str,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    let bytes = value.as_bytes();
    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let tag = builder.ins().iconst(types::I32, 3);
    builder.ins().store(MemFlagsData::new(), tag, output, 0);
    let flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), flags, output, 4);
    let payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), payload, output, 8);
    let bytes_pointer = if bytes.is_empty() {
        builder.ins().iconst(pointer_type, 0)
    } else {
        let size = u32::try_from(bytes.len()).map_err(|_| "String literal demasiado grande")?;
        let bytes_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3));
        let base = builder.ins().stack_addr(pointer_type, bytes_slot, 0);
        for (index, byte) in bytes.iter().enumerate() {
            let offset = i32::try_from(index).map_err(|_| "String literal demasiado grande")?;
            let value = builder.ins().iconst(types::I8, i64::from(*byte));
            builder.ins().store(MemFlagsData::new(), value, base, offset);
        }
        base
    };
    let length = builder.ins().iconst(pointer_type, bytes.len() as i64);
    let call = builder.ins().call(helpers.string_new, &[runtime_context, bytes_pointer, length, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    Ok(TypedValue { value: output, ty: ValueType::String })
}

fn lower_string_length(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    string: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    if string.ty != ValueType::String {
        return Err("len() requiere un string local".into());
    }
    let length_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let length_pointer = builder.ins().stack_addr(pointer_type, length_slot, 0);
    let zero = builder.ins().iconst(pointer_type, 0);
    builder.ins().store(MemFlagsData::new(), zero, length_pointer, 0);
    let call = builder.ins().call(helpers.string_len, &[runtime_context, string.value, length_pointer]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    let length = builder.ins().load(pointer_type, MemFlagsData::new(), length_pointer, 0);
    let value = builder.ins().fcvt_from_uint(types::F64, length);
    Ok(TypedValue { value, ty: ValueType::Number })
}

fn lower_string_index(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    string: TypedValue,
    index: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    if string.ty != ValueType::String || index.ty != ValueType::Number {
        return Err("La indexación de string requiere un string y un índice number".into());
    }
    let index_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let index_pointer = builder.ins().stack_addr(pointer_type, index_slot, 0);
    let index_tag = builder.ins().iconst(types::I32, 1);
    builder.ins().store(MemFlagsData::new(), index_tag, index_pointer, 0);
    let index_flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), index_flags, index_pointer, 4);
    let index_bits = builder.ins().bitcast(types::I64, MemFlagsData::new(), index.value);
    builder.ins().store(MemFlagsData::new(), index_bits, index_pointer, 8);

    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let tag = builder.ins().iconst(types::I32, 3);
    builder.ins().store(MemFlagsData::new(), tag, output, 0);
    let flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), flags, output, 4);
    let payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), payload, output, 8);
    let call = builder.ins().call(helpers.string_index, &[runtime_context, string.value, index_pointer, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    Ok(TypedValue { value: output, ty: ValueType::String })
}


fn write_typed_value(
    builder: &mut FunctionBuilder<'_>,
    destination: cranelift_codegen::ir::Value,
    value: TypedValue,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<(), String> {
    let (tag, payload) = match value.ty {
        ValueType::Number => (1i64, builder.ins().bitcast(types::I64, MemFlagsData::new(), value.value)),
        ValueType::Bool => (2i64, builder.ins().uextend(types::I64, value.value)),
        ValueType::String => {
            for (offset, ty) in [(0, types::I32), (4, types::I32), (8, types::I64)] {
                let part = builder.ins().load(ty, MemFlagsData::new(), value.value, offset);
                builder.ins().store(MemFlagsData::new(), part, destination, offset);
            }
            return Ok(());
        }
        _ => return Err("Las claves/valores de mapa Cranelift deben ser number/bool/string".into()),
    };
    let tag_value = builder.ins().iconst(types::I32, tag);
    builder.ins().store(MemFlagsData::new(), tag_value, destination, 0);
    let flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), flags, destination, 4);
    builder.ins().store(MemFlagsData::new(), payload, destination, 8);
    let _ = pointer_type;
    Ok(())
}

fn write_map_literal_value(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    expression: &Expression,
    destination: cranelift_codegen::ir::Value,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<(), String> {
    match &expression.kind {
        ExprKind::Number(value) if value.is_finite() => {
            let tag = builder.ins().iconst(types::I32, 1);
            let flags = builder.ins().iconst(types::I32, 0);
            let payload = builder.ins().iconst(types::I64, value.to_bits() as i64);
            builder.ins().store(MemFlagsData::new(), tag, destination, 0);
            builder.ins().store(MemFlagsData::new(), flags, destination, 4);
            builder.ins().store(MemFlagsData::new(), payload, destination, 8);
            Ok(())
        }
        ExprKind::Bool(value) => {
            let tag = builder.ins().iconst(types::I32, 2);
            let flags = builder.ins().iconst(types::I32, 0);
            let payload = builder.ins().iconst(types::I64, i64::from(*value));
            builder.ins().store(MemFlagsData::new(), tag, destination, 0);
            builder.ins().store(MemFlagsData::new(), flags, destination, 4);
            builder.ins().store(MemFlagsData::new(), payload, destination, 8);
            Ok(())
        }
        ExprKind::String(value) => {
            let lowered = lower_string_literal(builder, runtime_context, value, helpers, pointer_type)?;
            write_typed_value(builder, destination, lowered, pointer_type)
        }
        _ => Err("Los mapas locales Cranelift admiten claves y valores literales number/bool/string".into()),
    }
}

fn lower_map_literal(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    entries: &[(Expression, Expression)],
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    let value_type = match entries.first().map(|(_, value)| &value.kind) {
        Some(ExprKind::Bool(_)) => ValueType::MapBool,
        Some(ExprKind::String(_)) => ValueType::MapString,
        _ => ValueType::MapNumber,
    };
    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let tag = builder.ins().iconst(types::I32, 5);
    builder.ins().store(MemFlagsData::new(), tag, output, 0);
    let flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), flags, output, 4);
    let payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), payload, output, 8);

    let entries_pointer = if entries.is_empty() {
        builder.ins().iconst(pointer_type, 0)
    } else {
        let bytes = entries.len().checked_mul(32).and_then(|n| u32::try_from(n).ok())
            .ok_or("Map literal demasiado grande")?;
        let entries_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, bytes, 3));
        for (index, (key, value)) in entries.iter().enumerate() {
            let offset = i32::try_from(index.checked_mul(32).ok_or("Map literal demasiado grande")?)
                .map_err(|_| "Map literal demasiado grande")?;
            let key_pointer = builder.ins().stack_addr(pointer_type, entries_slot, offset);
            let value_pointer = builder.ins().stack_addr(pointer_type, entries_slot, offset + 16);
            write_map_literal_value(builder, runtime_context, key, key_pointer, helpers, pointer_type)?;
            write_map_literal_value(builder, runtime_context, value, value_pointer, helpers, pointer_type)?;
        }
        builder.ins().stack_addr(pointer_type, entries_slot, 0)
    };
    let length = builder.ins().iconst(pointer_type, entries.len() as i64);
    let call = builder.ins().call(helpers.map_new, &[runtime_context, entries_pointer, length, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    Ok(TypedValue { value: output, ty: value_type })
}

fn clone_map_value(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    source: cranelift_codegen::ir::Value,
    ty: ValueType,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> TypedValue {
    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let tag = builder.ins().iconst(types::I32, 5);
    builder.ins().store(MemFlagsData::new(), tag, output, 0);
    let flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), flags, output, 4);
    let payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), payload, output, 8);
    let call = builder.ins().call(helpers.map_clone, &[runtime_context, source, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    TypedValue { value: output, ty }
}

fn lower_map_length(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    map: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    if !matches!(map.ty, ValueType::MapNumber | ValueType::MapBool | ValueType::MapString) {
        return Err("len() requiere un mapa local".into());
    }
    let slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let output = builder.ins().stack_addr(pointer_type, slot, 0);
    let zero = builder.ins().iconst(pointer_type, 0);
    builder.ins().store(MemFlagsData::new(), zero, output, 0);
    let call = builder.ins().call(helpers.map_len, &[runtime_context, map.value, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    let length = builder.ins().load(pointer_type, MemFlagsData::new(), output, 0);
    let value = builder.ins().fcvt_from_uint(types::F64, length);
    Ok(TypedValue { value, ty: ValueType::Number })
}

fn lower_map_index(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    map: TypedValue,
    key: TypedValue,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    let result_type = match map.ty {
        ValueType::MapNumber => ValueType::Number,
        ValueType::MapBool => ValueType::Bool,
        ValueType::MapString => ValueType::String,
        _ => return Err("La indexación requiere un mapa local".into()),
    };
    let key_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let key_pointer = builder.ins().stack_addr(pointer_type, key_slot, 0);
    write_typed_value(builder, key_pointer, key, pointer_type)?;
    let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
    let tag = match result_type { ValueType::Number => 1, ValueType::Bool => 2, ValueType::String => 3, _ => unreachable!() };
    let tag_value = builder.ins().iconst(types::I32, tag);
    builder.ins().store(MemFlagsData::new(), tag_value, output, 0);
    let flags = builder.ins().iconst(types::I32, 0);
    builder.ins().store(MemFlagsData::new(), flags, output, 4);
    let payload = builder.ins().iconst(types::I64, 0);
    builder.ins().store(MemFlagsData::new(), payload, output, 8);
    let call = builder.ins().call(helpers.map_get, &[runtime_context, map.value, key_pointer, output]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    if result_type == ValueType::String {
        return Ok(TypedValue { value: output, ty: result_type });
    }
    let payload = builder.ins().load(types::I64, MemFlagsData::new(), output, 8);
    let value = match result_type {
        ValueType::Number => builder.ins().bitcast(types::F64, MemFlagsData::new(), payload),
        ValueType::Bool => builder.ins().ireduce(types::I8, payload),
        _ => unreachable!(),
    };
    Ok(TypedValue { value, ty: result_type })
}


fn lower_index_assignment(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    binding: BindingId,
    indices: &[Expression],
    value_expression: &Expression,
    values: &Values,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
    parameter_types: &HashMap<FunctionId, Vec<ValueType>>,
    function_refs: &HashMap<FunctionId, cranelift_codegen::ir::FuncRef>,
    arities: &HashMap<FunctionId, usize>,
    cell_ptrs: &HashMap<BindingId, cranelift_codegen::ir::Value>,
    function_captures: &HashMap<FunctionId, Vec<BindingId>>,
    helpers: &RuntimeFunctionRefs,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<(), String> {
    if indices.len() != 1 {
        return Err("IndexAssign Cranelift admite exactamente un índice".into());
    }
    let aggregate = values.get(&binding).copied()
        .ok_or_else(|| format!("Binding agregado no inicializado: {}", binding.0))?;
    let index = lower_expression_with_calls(
        builder, runtime_context, &indices[0], values, bindings, returns, parameter_types, function_refs,
        arities, cell_ptrs, function_captures, Some(helpers), pointer_type
    )?;
    let value = lower_expression_with_calls(
        builder, runtime_context, value_expression, values, bindings, returns, parameter_types, function_refs,
        arities, cell_ptrs, function_captures, Some(helpers), pointer_type
    )?;

    let helper = match aggregate.ty {
        ValueType::ArrayNumber => {
            if index.ty != ValueType::Number || value.ty != ValueType::Number {
                return Err("Array number requiere índice y valor number".into());
            }
            helpers.array_set
        }
        ValueType::ArrayBool => {
            if index.ty != ValueType::Number || value.ty != ValueType::Bool {
                return Err("Array bool requiere índice number y valor bool".into());
            }
            helpers.array_set
        }
        ValueType::MapNumber => {
            if !matches!(index.ty, ValueType::Number | ValueType::Bool | ValueType::String) || value.ty != ValueType::Number {
                return Err("Map number requiere clave number/bool/string y valor number".into());
            }
            helpers.map_set
        }
        ValueType::MapBool => {
            if !matches!(index.ty, ValueType::Number | ValueType::Bool | ValueType::String) || value.ty != ValueType::Bool {
                return Err("Map bool requiere clave number/bool/string y valor bool".into());
            }
            helpers.map_set
        }
        ValueType::MapString => {
            if !matches!(index.ty, ValueType::Number | ValueType::Bool | ValueType::String) || value.ty != ValueType::String {
                return Err("Map string requiere clave number/bool/string y valor string".into());
            }
            helpers.map_set
        }
        ValueType::String => return Err("Los strings Cranelift son inmutables".into()),
        _ => return Err("IndexAssign requiere un array o mapa local".into()),
    };

    let index_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let index_pointer = builder.ins().stack_addr(pointer_type, index_slot, 0);
    write_typed_value(builder, index_pointer, index, pointer_type)?;
    let value_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let value_pointer = builder.ins().stack_addr(pointer_type, value_slot, 0);
    write_typed_value(builder, value_pointer, value, pointer_type)?;
    let call = builder.ins().call(helper, &[runtime_context, aggregate.value, index_pointer, value_pointer]);
    let status = builder.inst_results(call)[0];
    record_runtime_status(builder, runtime_context, status, helpers);
    Ok(())
}


fn emit_function_return(
    builder: &mut FunctionBuilder<'_>,
    value: TypedValue,
    expected_type: ValueType,
    output_pointer: Option<cranelift_codegen::ir::Value>,
) -> Result<(), String> {
    if value.ty != expected_type {
        return Err("El valor devuelto no coincide con el tipo inferido de la función".into());
    }
    let result = if matches!(expected_type,
        ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String |
        ValueType::MapNumber | ValueType::MapBool | ValueType::MapString
    ) {
        let output = output_pointer.ok_or_else(|| "Falta el out-slot oculto para retorno agregado".to_string())?;
        // Aggregate expressions already have value-copy semantics: Read clones arrays/maps,
        // literals and calls create fresh handles, and strings are immutable.
        for (offset, ty) in [(0, types::I32), (4, types::I32), (8, types::I64)] {
            let part = builder.ins().load(ty, MemFlagsData::new(), value.value, offset);
            builder.ins().store(MemFlagsData::new(), part, output, offset);
        }
        builder.ins().f64const(0.0)
    } else {
        match expected_type {
            ValueType::Number => value.value,
            ValueType::Bool => {
                let truth = builder.ins().icmp_imm_u(
                    cranelift_codegen::ir::condcodes::IntCC::NotEqual,
                    value.value,
                    0,
                );
                let yes = builder.ins().f64const(1.0);
                let no = builder.ins().f64const(0.0);
                builder.ins().select(truth, yes, no)
            }
            _ => return Err("Tipo de retorno Cranelift no soportado".into()),
        }
    };
    builder.ins().return_(&[result]);
    Ok(())
}

fn expression_uses_array_runtime(expression: &Expression) -> bool {
    match &expression.kind {
        ExprKind::Array(_) | ExprKind::String(_) | ExprKind::Length(_) | ExprKind::Index { .. } => true,
        ExprKind::Binary { left, right, .. } => expression_uses_array_runtime(left) || expression_uses_array_runtime(right),
        ExprKind::Ternary { condition, when_true, when_false } =>
            expression_uses_array_runtime(condition) || expression_uses_array_runtime(when_true) || expression_uses_array_runtime(when_false),
        ExprKind::Map(_) => true,
        ExprKind::Builtin(Builtin::IoReadLine) | ExprKind::BuiltinCall { .. } => true,
        ExprKind::Call { args, .. } => args.iter().any(expression_uses_array_runtime),
        _ => false,
    }
}

fn statements_use_print_runtime(statements: &[Statement]) -> bool {
    statements.iter().any(|statement| match &statement.kind {
        StmtKind::Print(_) => true,
        StmtKind::Block { statements, .. } => statements_use_print_runtime(statements),
        StmtKind::If { then_body, else_body, .. } =>
            statements_use_print_runtime(then_body) || statements_use_print_runtime(else_body),
        StmtKind::While { body, .. } => statements_use_print_runtime(body),
        _ => false,
    })
}

fn statements_use_array_runtime(statements: &[Statement]) -> bool {
    statements.iter().any(|statement| match &statement.kind {
        StmtKind::Let { value, .. } | StmtKind::Assign { value, .. } | StmtKind::Print(value) | StmtKind::Return(value) =>
            expression_uses_array_runtime(value),
        StmtKind::IndexAssign { indices, value, .. } =>
            indices.iter().any(expression_uses_array_runtime) || expression_uses_array_runtime(value),
        StmtKind::Block { statements, .. } => statements_use_array_runtime(statements),
        StmtKind::If { condition, then_body, else_body, .. } =>
            expression_uses_array_runtime(condition) || statements_use_array_runtime(then_body) || statements_use_array_runtime(else_body),
        StmtKind::While { condition, body, .. } =>
            expression_uses_array_runtime(condition) || statements_use_array_runtime(body),
        StmtKind::Break | StmtKind::Continue => false,
    })
}

fn collect_assigned(statements: &[Statement], assigned: &mut HashSet<BindingId>) {
    for statement in statements {
        match &statement.kind {
            StmtKind::Assign { binding, .. } | StmtKind::IndexAssign { binding, .. } => {
                assigned.insert(*binding);
            }
            StmtKind::Block { statements, .. } => collect_assigned(statements, assigned),
            StmtKind::If { then_body, else_body, .. } => {
                collect_assigned(then_body, assigned);
                collect_assigned(else_body, assigned);
            }
            StmtKind::While { body, .. } => collect_assigned(body, assigned),
            _ => {}
        }
    }
}

fn collect_function_bindings(
    statements: &[Statement],
    functions: &mut HashMap<BindingId, FunctionId>,
) {
    for statement in statements {
        match &statement.kind {
            StmtKind::Let { binding, value } => {
                if let ExprKind::Closure(function) = &value.kind {
                    functions.insert(*binding, *function);
                }
            }
            StmtKind::Block { statements, .. } => collect_function_bindings(statements, functions),
            StmtKind::If { then_body, else_body, .. } => {
                collect_function_bindings(then_body, functions);
                collect_function_bindings(else_body, functions);
            }
            StmtKind::While { body, .. } => collect_function_bindings(body, functions),
            _ => {}
        }
    }
}

fn static_function_bindings(program: &Program) -> HashMap<BindingId, FunctionId> {
    let mut assigned = HashSet::new();
    collect_assigned(&program.statements, &mut assigned);
    for function in &program.functions {
        collect_assigned(&function.body.statements, &mut assigned);
    }

    let mut functions = HashMap::new();
    collect_function_bindings(&program.statements, &mut functions);
    for function in &program.functions {
        collect_function_bindings(&function.body.statements, &mut functions);
    }
    // A reassigned closure binding is not a statically stable direct callee.
    functions.retain(|binding, _| !assigned.contains(binding));
    functions
}

fn effective_captures(
    function: &crate::hir::Function,
    function_bindings: &HashMap<BindingId, FunctionId>,
) -> Vec<BindingId> {
    function.captures.iter()
        .filter_map(|capture| (!function_bindings.contains_key(&capture.binding))
            .then_some(capture.binding))
        .collect()
}

fn resolve_direct_callee(
    callee: &Expression,
    bindings: &HashMap<BindingId, FunctionId>,
) -> Result<FunctionId, String> {
    match &callee.kind {
        ExprKind::Closure(id) => Ok(*id),
        ExprKind::Read(binding) => bindings.get(binding).copied()
            .ok_or_else(|| format!("La llamada Cranelift no es estáticamente resoluble (BindingId {})", binding.0)),
        _ => Err("Cranelift requiere una llamada directa a una función conocida".into()),
    }
}

fn infer_expression_type(
    expression: &Expression,
    values: &HashMap<BindingId, ValueType>,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
) -> Result<Option<ValueType>, String> {
    Ok(match &expression.kind {
        ExprKind::Read(binding) => values.get(binding).copied(),
        ExprKind::Number(value) if value.is_finite() => Some(ValueType::Number),
        ExprKind::Number(_) => return Err("NaN e infinito no están soportados en funciones Cranelift".into()),
        ExprKind::Bool(_) => Some(ValueType::Bool),
        ExprKind::String(_) => Some(ValueType::String),
        ExprKind::Builtin(Builtin::IoReadLine) => Some(ValueType::String),
        ExprKind::BuiltinCall { builtin: Builtin::IoReadLine, args } => {
            if !args.is_empty() { return Err(format!("io_read_line() esperaba 0 argumentos y recibió {}", args.len())); }
            Some(ValueType::String)
        }
        ExprKind::BuiltinCall { builtin: Builtin::FsRead, args } => {
            if args.len() != 1 { return Err(format!("fs_read() esperaba 1 argumento y recibió {}", args.len())); }
            if infer_expression_type(&args[0], values, bindings, returns)? != Some(ValueType::String) {
                return Err("fs_read() requiere una ruta string".into());
            }
            Some(ValueType::String)
        }
        ExprKind::BuiltinCall { builtin: Builtin::FsWrite, args } => {
            if args.len() != 2 { return Err(format!("fs_write() esperaba 2 argumentos y recibió {}", args.len())); }
            for arg in args {
                if infer_expression_type(arg, values, bindings, returns)? != Some(ValueType::String) {
                    return Err("fs_write() requiere ruta y contenido string".into());
                }
            }
            Some(ValueType::Bool)
        }
        ExprKind::BuiltinCall { builtin, .. } => return Err(format!("Builtin {:?} todavía no está soportado por Cranelift", builtin)),
        ExprKind::Builtin(builtin) => return Err(format!("Builtin {:?} requiere llamada explícita", builtin)),
        ExprKind::Map(entries) => {
            let mut value_type = None;
            for (key, value) in entries {
                match &key.kind {
                    ExprKind::Number(number) if number.is_finite() => {},
                    ExprKind::Bool(_) | ExprKind::String(_) => {},
                    ExprKind::Number(_) => return Err("NaN e infinito no están soportados como claves de mapa Cranelift".into()),
                    _ => return Err("Las claves de mapa Cranelift deben ser literales number/bool/string".into()),
                }
                let item_type = match &value.kind {
                    ExprKind::Number(number) if number.is_finite() => ValueType::Number,
                    ExprKind::Number(_) => return Err("NaN e infinito no están soportados en mapas Cranelift".into()),
                    ExprKind::Bool(_) => ValueType::Bool,
                    ExprKind::String(_) => ValueType::String,
                    _ => return Err("Los valores de mapa Cranelift deben ser literales homogéneos number/bool/string".into()),
                };
                if value_type.is_some_and(|previous| previous != item_type) {
                    return Err("Los valores de un mapa local Cranelift deben ser homogéneos".into());
                }
                value_type = Some(item_type);
            }
            Some(match value_type.unwrap_or(ValueType::Number) {
                ValueType::Number => ValueType::MapNumber,
                ValueType::Bool => ValueType::MapBool,
                ValueType::String => ValueType::MapString,
                _ => unreachable!(),
            })
        }
        ExprKind::Array(items) => {
            let mut element_type = None;
            for item in items {
                let item_type = match &item.kind {
                    ExprKind::Number(value) if value.is_finite() => ValueType::Number,
                    ExprKind::Number(_) => return Err("NaN e infinito no están soportados en arrays Cranelift".into()),
                    ExprKind::Bool(_) => ValueType::Bool,
                    _ => return Err("Los arrays locales Cranelift admiten inicialmente literales homogéneos number/bool".into()),
                };
                if element_type.is_some_and(|previous| previous != item_type) {
                    return Err("Los arrays locales Cranelift deben ser homogéneos".into());
                }
                element_type = Some(item_type);
            }
            Some(match element_type.unwrap_or(ValueType::Number) {
                ValueType::Number => ValueType::ArrayNumber,
                ValueType::Bool => ValueType::ArrayBool,
                _ => unreachable!(),
            })
        }
        ExprKind::Length(target) => {
            let target_type = infer_expression_type(target, values, bindings, returns)?;
            if !matches!(target_type, Some(ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString)) {
                return Err(format!("len() en funciones Cranelift requiere un array, string o mapa local; destino={:?}; bindings conocidos={:?}", target.kind, values));
            }
            Some(ValueType::Number)
        }
        ExprKind::Index { target, index } => {
            let target_type = infer_expression_type(target, values, bindings, returns)?;
            let index_type = infer_expression_type(index, values, bindings, returns)?;
            match target_type {
                Some(ValueType::ArrayNumber) => {
                    if index_type != Some(ValueType::Number) { return Err("El índice de array Cranelift debe ser number".into()); }
                    Some(ValueType::Number)
                }
                Some(ValueType::ArrayBool) => {
                    if index_type != Some(ValueType::Number) { return Err("El índice de array Cranelift debe ser number".into()); }
                    Some(ValueType::Bool)
                }
                Some(ValueType::String) => {
                    if index_type != Some(ValueType::Number) { return Err("El índice de string Cranelift debe ser number".into()); }
                    Some(ValueType::String)
                }
                Some(ValueType::MapNumber) => {
                    if !matches!(index_type, Some(ValueType::Number | ValueType::Bool | ValueType::String)) {
                        return Err("La clave de mapa Cranelift debe ser number/bool/string".into());
                    }
                    Some(ValueType::Number)
                }
                Some(ValueType::MapBool) => {
                    if !matches!(index_type, Some(ValueType::Number | ValueType::Bool | ValueType::String)) {
                        return Err("La clave de mapa Cranelift debe ser number/bool/string".into());
                    }
                    Some(ValueType::Bool)
                }
                Some(ValueType::MapString) => {
                    if !matches!(index_type, Some(ValueType::Number | ValueType::Bool | ValueType::String)) {
                        return Err("La clave de mapa Cranelift debe ser number/bool/string".into());
                    }
                    Some(ValueType::String)
                }
                _ => return Err("La indexación requiere un array, string o mapa local".into()),
            }
        }
        ExprKind::Read(binding) => values.get(binding).copied(),
        ExprKind::Binary { op, left, right } => {
            let left = infer_expression_type(left, values, bindings, returns)?;
            let right = infer_expression_type(right, values, bindings, returns)?;
            if left.is_some() && right.is_some() && left != right {
                return Err("Tipos incompatibles en expresión de función Cranelift".into());
            }
            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                    if left.is_some_and(|ty| ty != ValueType::Number) || right.is_some_and(|ty| ty != ValueType::Number) {
                        return Err("La aritmética de funciones Cranelift requiere number".into());
                    }
                    Some(ValueType::Number)
                }
                BinaryOp::Less | BinaryOp::Greater | BinaryOp::Equal | BinaryOp::NotEqual => {
                    if left.is_some_and(|ty| ty != ValueType::Number) || right.is_some_and(|ty| ty != ValueType::Number) {
                        return Err("Las comparaciones de funciones Cranelift requieren number".into());
                    }
                    Some(ValueType::Bool)
                }
            }
        }
        ExprKind::Ternary { condition, when_true, when_false } => {
            let condition = infer_expression_type(condition, values, bindings, returns)?;
            if condition == Some(ValueType::Number) {
                return Err("La condición ternaria de una función debe ser bool".into());
            }
            let yes = infer_expression_type(when_true, values, bindings, returns)?;
            let no = infer_expression_type(when_false, values, bindings, returns)?;
            match (yes, no) {
                (Some(a), Some(b)) if a != b => return Err("Las ramas ternarias deben tener el mismo tipo".into()),
                (Some(a), _) | (_, Some(a)) => Some(a),
                _ => None,
            }
        }
        ExprKind::Call { callee, args: _ } => {
            let function = resolve_direct_callee(callee, bindings)?;
            if let Some(result) = returns.get(&function) { Some(*result) } else { None }
        }
        _ => return Err(format!("Expresión no soportada en funciones Cranelift: {:?}", expression.kind)),
    })
}

fn infer_statement_return_type(
    statements: &[Statement],
    values: &mut HashMap<BindingId, ValueType>,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
) -> Result<Option<ValueType>, String> {
    let mut result = None;
    for statement in statements {
        let found = match &statement.kind {
            StmtKind::Let { binding, value } if matches!(value.kind, ExprKind::Closure(_)) => None,
            StmtKind::Let { binding, value } => {
                if let Some(ty) = infer_expression_type(value, values, bindings, returns)? {
                    values.insert(*binding, ty);
                }
                None
            }
            StmtKind::Assign { binding, value } => {
                if let Some(ty) = infer_expression_type(value, values, bindings, returns)? {
                    values.insert(*binding, ty);
                }
                None
            }
            StmtKind::Return(expression) => infer_expression_type(expression, values, bindings, returns)?,
            StmtKind::Block { statements, .. } => {
                let mut nested = values.clone();
                infer_statement_return_type(statements, &mut nested, bindings, returns)?
            }
            StmtKind::If { then_body, else_body, .. } => {
                let mut yes = values.clone();
                let mut no = values.clone();
                let a = infer_statement_return_type(then_body, &mut yes, bindings, returns)?;
                let b = infer_statement_return_type(else_body, &mut no, bindings, returns)?;
                match (a, b) {
                    (Some(a), Some(b)) if a != b => return Err("Las ramas de retorno de una función deben tener el mismo tipo".into()),
                    (Some(a), _) | (_, Some(a)) => Some(a),
                    _ => None,
                }
            }
            StmtKind::While { body, .. } => {
                let mut nested = values.clone();
                infer_statement_return_type(body, &mut nested, bindings, returns)?
            }
            _ => None,
        };
        if let Some(ty) = found {
            if result.is_some_and(|previous| previous != ty) {
                return Err("Una función no puede devolver tipos incompatibles en distintas rutas".into());
            }
            result = Some(ty);
        }
    }
    Ok(result)
}

fn record_call_parameter_constraints(
    expression: &Expression,
    values: &HashMap<BindingId, ValueType>,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
    constraints: &mut HashMap<FunctionId, Vec<Option<ValueType>>>,
) -> Result<(), String> {
    match &expression.kind {
        ExprKind::Call { callee, args } => {
            let target = resolve_direct_callee(callee, bindings)?;
            let arity_matches = constraints.get(&target).is_some_and(|slots| slots.len() == args.len());
            for (index, argument) in args.iter().enumerate() {
                if arity_matches {
                    if let Some(found) = infer_expression_type(argument, values, bindings, returns)? {
                        let slots = constraints.get_mut(&target)
                            .expect("parameter constraints were initialized for every function");
                        if slots[index].is_some_and(|previous| previous != found) {
                            return Err(format!("El parámetro {} de FunctionId {} recibe tipos incompatibles", index, target.0));
                        }
                        slots[index] = Some(found);
                    }
                }
                record_call_parameter_constraints(argument, values, bindings, returns, constraints)?;
            }
            record_call_parameter_constraints(callee, values, bindings, returns, constraints)?;
        }
        ExprKind::Binary { left, right, .. } => {
            record_call_parameter_constraints(left, values, bindings, returns, constraints)?;
            record_call_parameter_constraints(right, values, bindings, returns, constraints)?;
        }
        ExprKind::Ternary { condition, when_true, when_false } => {
            record_call_parameter_constraints(condition, values, bindings, returns, constraints)?;
            record_call_parameter_constraints(when_true, values, bindings, returns, constraints)?;
            record_call_parameter_constraints(when_false, values, bindings, returns, constraints)?;
        }
        ExprKind::Array(items) | ExprKind::BuiltinCall { args: items, .. } => {
            for item in items {
                record_call_parameter_constraints(item, values, bindings, returns, constraints)?;
            }
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                record_call_parameter_constraints(key, values, bindings, returns, constraints)?;
                record_call_parameter_constraints(value, values, bindings, returns, constraints)?;
            }
        }
        ExprKind::Length(target) => record_call_parameter_constraints(target, values, bindings, returns, constraints)?,
        ExprKind::Index { target, index } => {
            record_call_parameter_constraints(target, values, bindings, returns, constraints)?;
            record_call_parameter_constraints(index, values, bindings, returns, constraints)?;
        }
        _ => {}
    }
    Ok(())
}

fn record_statement_parameter_constraints(
    statements: &[Statement],
    values: &mut HashMap<BindingId, ValueType>,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
    constraints: &mut HashMap<FunctionId, Vec<Option<ValueType>>>,
) -> Result<(), String> {
    for statement in statements {
        match &statement.kind {
            StmtKind::Let { binding, value } | StmtKind::Assign { binding, value } => {
                record_call_parameter_constraints(value, values, bindings, returns, constraints)?;
                if !matches!(value.kind, ExprKind::Closure(_)) {
                    if let Some(ty) = infer_expression_type(value, values, bindings, returns)? {
                        values.insert(*binding, ty);
                    }
                }
            }
            StmtKind::IndexAssign { indices, value, .. } => {
                for index in indices {
                    record_call_parameter_constraints(index, values, bindings, returns, constraints)?;
                }
                record_call_parameter_constraints(value, values, bindings, returns, constraints)?;
            }
            StmtKind::Print(value) | StmtKind::Return(value) => {
                record_call_parameter_constraints(value, values, bindings, returns, constraints)?;
            }
            StmtKind::Block { statements, .. } => {
                let mut nested = values.clone();
                record_statement_parameter_constraints(statements, &mut nested, bindings, returns, constraints)?;
            }
            StmtKind::If { condition, then_body, else_body, .. } => {
                record_call_parameter_constraints(condition, values, bindings, returns, constraints)?;
                let mut yes = values.clone();
                let mut no = values.clone();
                record_statement_parameter_constraints(then_body, &mut yes, bindings, returns, constraints)?;
                record_statement_parameter_constraints(else_body, &mut no, bindings, returns, constraints)?;
            }
            StmtKind::While { condition, body, .. } => {
                record_call_parameter_constraints(condition, values, bindings, returns, constraints)?;
                let mut nested = values.clone();
                record_statement_parameter_constraints(body, &mut nested, bindings, returns, constraints)?;
            }
            StmtKind::Break | StmtKind::Continue => {}
        }
    }
    Ok(())
}

fn infer_function_parameter_types(
    program: &Program,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
) -> Result<HashMap<FunctionId, Vec<ValueType>>, String> {
    let mut inferred: HashMap<FunctionId, Vec<Option<ValueType>>> = program.functions.iter()
        .map(|function| (function.id, vec![None; function.params.len()]))
        .collect();
    for _ in 0..=program.functions.len() {
        let mut constraints: HashMap<_, _> = program.functions.iter()
            .map(|function| (function.id, vec![None; function.params.len()]))
            .collect();

        // Calls from module-level statements are part of the same static call
        // graph as calls inside functions. Include them when inferring aggregate
        // parameter types; otherwise a function called only by hl_entry falls
        // back to Number and its local indexing is rejected during lowering.
        let mut module_values = HashMap::new();
        record_statement_parameter_constraints(
            &program.statements,
            &mut module_values,
            bindings,
            returns,
            &mut constraints,
        )?;

        for function in &program.functions {
            let mut values = HashMap::new();
            for (index, parameter) in function.params.iter().enumerate() {
                if let Some(ty) = inferred[&function.id][index] {
                    values.insert(*parameter, ty);
                }
            }
            for capture in &function.captures {
                values.entry(capture.binding).or_insert(ValueType::Number);
            }
            record_statement_parameter_constraints(
                &function.body.statements, &mut values, bindings, returns, &mut constraints
            )?;
            if let Some(expression) = &function.body.expression {
                record_call_parameter_constraints(expression, &values, bindings, &HashMap::new(), &mut constraints)?;
            }
        }
        let mut changed = false;
        for (function, slots) in constraints {
            let target = inferred.get_mut(&function)
                .ok_or_else(|| format!("FunctionId desconocido al inferir parámetros: {}", function.0))?;
            // Preserve the established call-lowering arity diagnostic; a malformed
            // call must not abort parameter inference before the normal validator.
            if target.len() != slots.len() {
                continue;
            }
            for (index, found) in slots.into_iter().enumerate() {
                if let Some(found) = found {
                    if target[index].is_some_and(|previous| previous != found) {
                        return Err(format!("El parámetro {} de FunctionId {} recibe tipos incompatibles", index, function.0));
                    }
                    if target[index].is_none() {
                        target[index] = Some(found);
                        changed = true;
                    }
                }
            }
        }
        if !changed { break; }
    }
    Ok(inferred.into_iter().map(|(function, slots)| {
        (function, slots.into_iter().map(|slot| slot.unwrap_or(ValueType::Number)).collect())
    }).collect())
}

fn infer_return_types(
    program: &Program,
    bindings: &HashMap<BindingId, FunctionId>,
    parameter_types: &HashMap<FunctionId, Vec<ValueType>>,
    allow_incomplete: bool,
) -> Result<HashMap<FunctionId, ValueType>, String> {
    let mut returns = HashMap::new();
    // Fixed-point iteration resolves forward and recursive references whenever
    // a function has a concrete base/result expression.
    for _ in 0..=program.functions.len() {
        let mut changed = false;
        for function in &program.functions {
            let mut values = HashMap::new();
            for (index, parameter) in function.params.iter().enumerate() {
                values.insert(*parameter, parameter_types[&function.id][index]);
            }
            for capture in &function.captures {
                values.insert(capture.binding, ValueType::Number);
            }
            let inferred_result = match &function.body.expression {
                Some(expression) => infer_expression_type(expression, &values, bindings, &returns),
                None if function.body.statements.is_empty() && function.body.implicit_zero_return => {
                    Ok(Some(ValueType::Number))
                }
                None => infer_statement_return_type(
                    &function.body.statements, &mut values, bindings, &returns
                ).map(|result| result.or_else(|| if function.body.implicit_zero_return { Some(ValueType::Number) } else { None })),
            };
            let inferred = match inferred_result {
                Ok(value) => value,
                Err(_) if allow_incomplete => continue,
                Err(error) => return Err(error),
            };
            if let Some(ty) = inferred {
                if returns.get(&function.id) != Some(&ty) {
                    returns.insert(function.id, ty);
                    changed = true;
                }
            }
        }
        if !changed { break; }
    }
    if !allow_incomplete {
        for function in &program.functions {
            if !returns.contains_key(&function.id) {
                return Err(format!("No se pudo inferir el tipo de retorno de FunctionId {}", function.id.0));
            }
        }
    }
    Ok(returns)
}

fn lower_expression_with_calls(
    builder: &mut FunctionBuilder<'_>,
    runtime_context: cranelift_codegen::ir::Value,
    expression: &Expression,
    values: &Values,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
    parameter_types: &HashMap<FunctionId, Vec<ValueType>>,
    function_refs: &HashMap<FunctionId, cranelift_codegen::ir::FuncRef>,
    arities: &HashMap<FunctionId, usize>,
    cell_ptrs: &HashMap<BindingId, cranelift_codegen::ir::Value>,
    function_captures: &HashMap<FunctionId, Vec<BindingId>>,
    runtime_helpers: Option<&RuntimeFunctionRefs>,
    pointer_type: cranelift_codegen::ir::Type,
) -> Result<TypedValue, String> {
    match &expression.kind {
        ExprKind::Read(binding) if values.get(binding).is_some_and(|value| matches!(value.ty, ValueType::MapNumber | ValueType::MapBool | ValueType::MapString)) => {
            let value = values[binding];
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de mapas no declarado".to_string())?;
            Ok(clone_map_value(builder, runtime_context, value.value, value.ty, helpers, pointer_type))
        }
        ExprKind::Read(binding) if values.get(binding).is_some_and(|value| value.ty == ValueType::String) => {
            Ok(values[binding])
        }
        ExprKind::Read(binding) if values.get(binding).is_some_and(|value| matches!(value.ty, ValueType::ArrayNumber | ValueType::ArrayBool)) => {
            let value = values[binding];
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de arrays no declarado".to_string())?;
            Ok(clone_array_value(builder, runtime_context, value.value, value.ty, helpers, pointer_type))
        }
        ExprKind::Array(items) => {
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de arrays no declarado".to_string())?;
            lower_array_literal(builder, runtime_context, items, helpers, pointer_type)
        },
        ExprKind::Map(entries) => {
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de mapas no declarado".to_string())?;
            lower_map_literal(builder, runtime_context, entries, helpers, pointer_type)
        },
        ExprKind::String(value) => {
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de strings no declarado".to_string())?;
            lower_string_literal(builder, runtime_context, value, helpers, pointer_type)
        },
        ExprKind::Length(target) => {
            let array = match &target.kind {
                ExprKind::Read(binding) => values.get(binding).copied()
                    .ok_or_else(|| format!("Array local no inicializado: BindingId {}", binding.0))?,
                _ => lower_expression_with_calls(builder, runtime_context, target, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?,
            };
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de agregados no declarado".to_string())?;
            match array.ty {
                ValueType::String => lower_string_length(builder, runtime_context, array, helpers, pointer_type),
                ValueType::ArrayNumber | ValueType::ArrayBool => lower_array_length(builder, runtime_context, array, helpers, pointer_type),
                ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => lower_map_length(builder, runtime_context, array, helpers, pointer_type),
                _ => Err("len() requiere un array, string o mapa local".into()),
            }
        }
        ExprKind::Index { target, index } => {
            let array = match &target.kind {
                ExprKind::Read(binding) => values.get(binding).copied()
                    .ok_or_else(|| format!("Array local no inicializado: BindingId {}", binding.0))?,
                _ => lower_expression_with_calls(builder, runtime_context, target, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?,
            };
            let index = lower_expression_with_calls(builder, runtime_context, index, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de agregados no declarado".to_string())?;
            match array.ty {
                ValueType::String => lower_string_index(builder, runtime_context, array, index, helpers, pointer_type),
                ValueType::ArrayNumber | ValueType::ArrayBool => lower_array_index(builder, runtime_context, array, index, helpers, pointer_type),
                ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => lower_map_index(builder, runtime_context, array, index, helpers, pointer_type),
                _ => Err("La indexación requiere un array, string o mapa local".into()),
            }
        }
        ExprKind::Read(binding) if cell_ptrs.contains_key(binding) => {
            let pointer = cell_ptrs[binding];
            let value = builder.ins().load(types::F64, MemFlagsData::new(), pointer, 0);
            Ok(TypedValue { value, ty: ValueType::Number })
        }
        ExprKind::Call { callee, args } => {
            let target = resolve_direct_callee(callee, bindings)?;
            let target_return = *returns.get(&target)
                .ok_or_else(|| format!("Retorno desconocido para FunctionId {}", target.0))?;
            let reference = *function_refs.get(&target)
                .ok_or_else(|| format!("Función Cranelift no declarada: {}", target.0))?;
            let expected_arity = arities.get(&target).copied().unwrap_or(0);
            if args.len() != expected_arity {
                return Err(format!("La función esperaba {} argumentos y recibió {}", expected_arity, args.len()));
            }
            let aggregate_return = matches!(target_return,
                ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String |
                ValueType::MapNumber | ValueType::MapBool | ValueType::MapString
            );
            let mut lowered_args = Vec::with_capacity(2 + args.len() + function_captures.get(&target).map_or(0, Vec::len));
            // Every generated function shares the caller's runtime context.
            lowered_args.push(runtime_context);
            let return_output = if aggregate_return {
                let slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
                let output = builder.ins().stack_addr(pointer_type, slot, 0);
                let tag = match target_return {
                    ValueType::String => 3,
                    ValueType::ArrayNumber | ValueType::ArrayBool => 4,
                    ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => 5,
                    _ => unreachable!(),
                };
                let tag_value = builder.ins().iconst(types::I32, tag);
                builder.ins().store(MemFlagsData::new(), tag_value, output, 0);
                let flags = builder.ins().iconst(types::I32, 0);
                builder.ins().store(MemFlagsData::new(), flags, output, 4);
                let payload = builder.ins().iconst(types::I64, 0);
                builder.ins().store(MemFlagsData::new(), payload, output, 8);
                lowered_args.push(output);
                Some(output)
            } else {
                None
            };
            for captured in function_captures.get(&target).into_iter().flatten() {
                let pointer = cell_ptrs.get(captured).copied().ok_or_else(|| format!(
                    "FunctionId {} requiere la celda compartida de BindingId {}",
                    target.0, captured.0
                ))?;
                lowered_args.push(pointer);
            }
            for (index, argument) in args.iter().enumerate() {
                let value = lower_expression_with_calls(builder, runtime_context, argument, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
                let expected = parameter_types.get(&target).and_then(|types| types.get(index)).copied()
                    .ok_or_else(|| format!("Tipo de parámetro desconocido para FunctionId {}", target.0))?;
                if value.ty != expected {
                    return Err(format!("El parámetro {} de FunctionId {} requiere {:?} y recibió {:?}", index, target.0, expected, value.ty));
                }
                lowered_args.push(value.value);
            }
            let call = builder.ins().call(reference, &lowered_args);
            let raw = builder.inst_results(call)[0];
            match target_return {
                ValueType::Number => Ok(TypedValue { value: raw, ty: ValueType::Number }),
                ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => {
                    Ok(TypedValue { value: return_output.ok_or_else(|| "Falta el out-slot del retorno agregado".to_string())?, ty: target_return })
                }
                ValueType::Bool => {
                    let zero = builder.ins().f64const(0.0);
                    let predicate = builder.ins().fcmp(FloatCC::NotEqual, raw, zero);
                    let yes = builder.ins().iconst(types::I8, 1);
                    let no = builder.ins().iconst(types::I8, 0);
                    let value = builder.ins().select(predicate, yes, no);
                    Ok(TypedValue { value, ty: ValueType::Bool })
                }
            }
        }
        ExprKind::Binary { op, left, right } => {
            let left = lower_expression_with_calls(builder, runtime_context, left, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
            let right = lower_expression_with_calls(builder, runtime_context, right, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
            if left.ty != right.ty { return Err("Tipos incompatibles en operación Cranelift".into()); }
            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                    if left.ty != ValueType::Number { return Err("La aritmética requiere number".into()); }
                    let value = match op {
                        BinaryOp::Add => builder.ins().fadd(left.value, right.value),
                        BinaryOp::Sub => builder.ins().fsub(left.value, right.value),
                        BinaryOp::Mul => builder.ins().fmul(left.value, right.value),
                        BinaryOp::Div => builder.ins().fdiv(left.value, right.value),
                        _ => unreachable!(),
                    };
                    Ok(TypedValue { value, ty: ValueType::Number })
                }
                BinaryOp::Less | BinaryOp::Greater | BinaryOp::Equal | BinaryOp::NotEqual => {
                    if left.ty != ValueType::Number { return Err("La comparación requiere number".into()); }
                    let cc = match op {
                        BinaryOp::Less => FloatCC::LessThan,
                        BinaryOp::Greater => FloatCC::GreaterThan,
                        BinaryOp::Equal => FloatCC::Equal,
                        BinaryOp::NotEqual => FloatCC::NotEqual,
                        _ => unreachable!(),
                    };
                    let predicate = builder.ins().fcmp(cc, left.value, right.value);
                    let yes = builder.ins().iconst(types::I8, 1);
                    let no = builder.ins().iconst(types::I8, 0);
                    let value = builder.ins().select(predicate, yes, no);
                    Ok(TypedValue { value, ty: ValueType::Bool })
                }
            }
        }
        ExprKind::Ternary { condition, when_true, when_false } => {
            let condition = lower_expression_with_calls(builder, runtime_context, condition, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
            if condition.ty != ValueType::Bool { return Err("La condición ternaria debe ser bool".into()); }

            let mut known_types: HashMap<_, _> = values.iter()
                .map(|(binding, value)| (*binding, value.ty)).collect();
            for binding in cell_ptrs.keys() {
                known_types.insert(*binding, ValueType::Number);
            }
            let yes_type = infer_expression_type(when_true, &known_types, bindings, returns)?
                .ok_or_else(|| "No se pudo inferir el tipo de la rama verdadera".to_string())?;
            let no_type = infer_expression_type(when_false, &known_types, bindings, returns)?
                .ok_or_else(|| "No se pudo inferir el tipo de la rama falsa".to_string())?;
            if yes_type != no_type {
                return Err("Las ramas ternarias deben tener el mismo tipo".into());
            }
            let result_cranelift_type = match yes_type {
                ValueType::Number => types::F64,
                ValueType::Bool => types::I8,
                ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => pointer_type,
            };
            let then_block = builder.create_block();
            let else_block = builder.create_block();
            let merge_block = builder.create_block();
            let result = builder.append_block_param(merge_block, result_cranelift_type);
            let predicate = builder.ins().icmp_imm_u(
                cranelift_codegen::ir::condcodes::IntCC::NotEqual,
                condition.value,
                0,
            );
            builder.ins().brif(predicate, then_block, &[], else_block, &[]);

            builder.switch_to_block(then_block);
            builder.seal_block(then_block);
            let yes = lower_expression_with_calls(builder, runtime_context, when_true, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
            if yes.ty != yes_type { return Err("Tipo inesperado en la rama verdadera".into()); }
            builder.ins().jump(merge_block, &[BlockArg::Value(yes.value)]);

            builder.switch_to_block(else_block);
            builder.seal_block(else_block);
            let no = lower_expression_with_calls(builder, runtime_context, when_false, values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, runtime_helpers, pointer_type)?;
            if no.ty != no_type { return Err("Tipo inesperado en la rama falsa".into()); }
            builder.ins().jump(merge_block, &[BlockArg::Value(no.value)]);

            builder.switch_to_block(merge_block);
            builder.seal_block(merge_block);
            Ok(TypedValue { value: result, ty: yes_type })
        }
        ExprKind::Builtin(Builtin::IoReadLine) => {
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de io_read_line no declarado".to_string())?;
            let slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let output = builder.ins().stack_addr(pointer_type, slot, 0);
            let tag = builder.ins().iconst(types::I32, 3);
            let flags = builder.ins().iconst(types::I32, 0);
            let payload = builder.ins().iconst(types::I64, 0);
            builder.ins().store(MemFlagsData::new(), tag, output, 0);
            builder.ins().store(MemFlagsData::new(), flags, output, 4);
            builder.ins().store(MemFlagsData::new(), payload, output, 8);
            let call = builder.ins().call(helpers.io_read_line, &[runtime_context, output]);
            let status = builder.inst_results(call)[0];
            record_runtime_status(builder, runtime_context, status, helpers);
            Ok(TypedValue { value: output, ty: ValueType::String })
        }
        ExprKind::Builtin(builtin) => Err(format!("Builtin {:?} no soportado por Cranelift", builtin)),
        ExprKind::BuiltinCall { builtin: Builtin::FsRead, args } => {
            if args.len() != 1 { return Err(format!("fs_read() esperaba 1 argumento y recibió {}", args.len())); }
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de filesystem no declarado".to_string())?;
            let path = lower_expression_with_calls(builder, runtime_context, &args[0], values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, Some(helpers), pointer_type)?;
            if path.ty != ValueType::String { return Err("fs_read() requiere una ruta string".into()); }
            let path_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let path_pointer = builder.ins().stack_addr(pointer_type, path_slot, 0);
            write_typed_value(builder, path_pointer, path, pointer_type)?;
            let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
            let tag = builder.ins().iconst(types::I32, 3);
            let flags = builder.ins().iconst(types::I32, 0);
            let payload = builder.ins().iconst(types::I64, 0);
            builder.ins().store(MemFlagsData::new(), tag, output, 0);
            builder.ins().store(MemFlagsData::new(), flags, output, 4);
            builder.ins().store(MemFlagsData::new(), payload, output, 8);
            let call = builder.ins().call(helpers.fs_read, &[runtime_context, path_pointer, output]);
            let status = builder.inst_results(call)[0];
            record_runtime_status(builder, runtime_context, status, helpers);
            Ok(TypedValue { value: output, ty: ValueType::String })
        }
        ExprKind::BuiltinCall { builtin: Builtin::FsWrite, args } => {
            if args.len() != 2 { return Err(format!("fs_write() esperaba 2 argumentos y recibió {}", args.len())); }
            let helpers = runtime_helpers.ok_or_else(|| "Runtime Cranelift de filesystem no declarado".to_string())?;
            let path = lower_expression_with_calls(builder, runtime_context, &args[0], values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, Some(helpers), pointer_type)?;
            let content = lower_expression_with_calls(builder, runtime_context, &args[1], values, bindings, returns, parameter_types, function_refs, arities, cell_ptrs, function_captures, Some(helpers), pointer_type)?;
            if path.ty != ValueType::String || content.ty != ValueType::String {
                return Err("fs_write() requiere ruta y contenido string".into());
            }
            let path_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let path_pointer = builder.ins().stack_addr(pointer_type, path_slot, 0);
            write_typed_value(builder, path_pointer, path, pointer_type)?;
            let content_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let content_pointer = builder.ins().stack_addr(pointer_type, content_slot, 0);
            write_typed_value(builder, content_pointer, content, pointer_type)?;
            let output_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
            let output = builder.ins().stack_addr(pointer_type, output_slot, 0);
            let tag = builder.ins().iconst(types::I32, 2);
            let flags = builder.ins().iconst(types::I32, 0);
            let payload = builder.ins().iconst(types::I64, 0);
            builder.ins().store(MemFlagsData::new(), tag, output, 0);
            builder.ins().store(MemFlagsData::new(), flags, output, 4);
            builder.ins().store(MemFlagsData::new(), payload, output, 8);
            let call = builder.ins().call(helpers.fs_write, &[runtime_context, path_pointer, content_pointer, output]);
            let status = builder.inst_results(call)[0];
            record_runtime_status(builder, runtime_context, status, helpers);
            let payload = builder.ins().load(types::I64, MemFlagsData::new(), output, 8);
            let value = builder.ins().ireduce(types::I8, payload);
            Ok(TypedValue { value, ty: ValueType::Bool })
        }
        ExprKind::BuiltinCall { builtin, .. } => Err(format!(
            "Builtin {:?} todavía no está soportado por Cranelift",
            builtin
        )),
        _ => crate::cranelift_typed::lower_expression(builder, expression, values),
    }
}

/// Emit an object containing statically resolved functions. Each native function
/// receives a fresh machine-stack activation; its planned parameter slots are
/// checked against MemoryPlan before being mapped to Cranelift block parameters.
pub fn emit_function_object(
    program: &Program,
    memory: &MemoryPlan,
    output: &Path,
) -> Result<(), String> {
    memory::validate_function_activation_plan(program, memory)?;
    let bindings = static_function_bindings(program);
    // Parameter types and return types depend on each other across call chains.
    // Resolve them together so aggregate returns flow through forwarding
    // functions before their downstream parameters are assigned a fallback.
    let mut parameter_types = HashMap::new();
    let mut returns = HashMap::new();
    for _ in 0..=program.functions.len().saturating_mul(2).max(1) {
        let next_parameters = infer_function_parameter_types(program, &bindings, &returns)?;
        let next_returns = infer_return_types(program, &bindings, &next_parameters, true)?;
        let stable = next_parameters == parameter_types && next_returns == returns;
        parameter_types = next_parameters;
        returns = next_returns;
        if stable {
            break;
        }
    }
    // Re-run strictly after the mutually dependent parameter/return types converge.
    returns = infer_return_types(program, &bindings, &parameter_types, false)?;
    let arities: HashMap<_, _> = program.functions.iter()
        .map(|function| (function.id, function.params.len())).collect();

    let function_captures: HashMap<_, _> = program.functions.iter()
        .map(|function| (function.id, effective_captures(function, &bindings))).collect();
    for function in &program.functions {
        let activation = memory.function_activations.get(&function.id)
            .ok_or_else(|| format!("MemoryPlan sin activación para FunctionId {}", function.id.0))?;
        if activation.parameter_slots.len() != function.params.len() {
            return Err(format!("Plan de parámetros incoherente en FunctionId {}", function.id.0));
        }
        for (index, parameter) in function.params.iter().enumerate() {
            let expected = if let Some(slot) = activation.frame_slots.get(parameter) {
                ActivationBindingSlot::Frame(*slot)
            } else if let Some(slot) = activation.cell_slots.get(parameter) {
                ActivationBindingSlot::CaptureCell(*slot)
            } else {
                return Err(format!("Parámetro {} sin destino en FunctionId {}", parameter.0, function.id.0));
            };
            if activation.parameter_slots.get(index) != Some(&expected) {
                return Err(format!("Destino incoherente del parámetro {} en FunctionId {}", parameter.0, function.id.0));
            }
        }
        for captured in &function_captures[&function.id] {
            let metadata = program.bindings.get(captured.0 as usize)
                .ok_or_else(|| format!("BindingId capturado inválido {}", captured.0))?;
            if function.parent.is_none() || metadata.function_owner != function.parent {
                return Err(format!(
                    "FunctionId {} captura BindingId {} fuera de su activación padre; las capturas de módulo/escaping aún no están soportadas",
                    function.id.0, captured.0
                ));
            }
        }
    }

    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa = cranelift_native::builder().map_err(|error| error.to_string())?
        .finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(isa, b"hacklang-functions", default_libcall_names())
        .map_err(|error| error.to_string())?;
    let mut module = ObjectModule::new(object_builder);

    let pointer_type = module.target_config().pointer_type();
    // The exported module entrypoint lowers top-level statements too; include
    // them when deciding whether the shared aggregate runtime imports are needed.
    let uses_array_runtime = statements_use_array_runtime(&program.statements)
        || statements_use_print_runtime(&program.statements)
        || program.functions.iter().any(|function|
        function.body.expression.as_ref().is_some_and(expression_uses_array_runtime)
            || statements_use_array_runtime(&function.body.statements)
            || statements_use_print_runtime(&function.body.statements)
            || parameter_types[&function.id].iter().any(|ty| matches!(ty,
                ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String |
                ValueType::MapNumber | ValueType::MapBool | ValueType::MapString
            )));
    let runtime_helper_ids = if uses_array_runtime {
        let mut array_new_signature = module.make_signature();
        array_new_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        array_new_signature.returns.push(AbiParam::new(types::I32));
        let array_new_id = module.declare_function("hl_cranelift_array_new", Linkage::Import, &array_new_signature)
            .map_err(|error| error.to_string())?;
        let mut array_clone_signature = module.make_signature();
        array_clone_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        array_clone_signature.returns.push(AbiParam::new(types::I32));
        let array_clone_id = module.declare_function("hl_cranelift_array_clone", Linkage::Import, &array_clone_signature)
            .map_err(|error| error.to_string())?;
        let mut array_len_signature = module.make_signature();
        array_len_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        array_len_signature.returns.push(AbiParam::new(types::I32));
        let array_len_id = module.declare_function("hl_cranelift_array_len", Linkage::Import, &array_len_signature)
            .map_err(|error| error.to_string())?;
        let mut array_get_signature = module.make_signature();
        array_get_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        array_get_signature.returns.push(AbiParam::new(types::I32));
        let array_get_id = module.declare_function("hl_cranelift_array_get", Linkage::Import, &array_get_signature)
            .map_err(|error| error.to_string())?;
        let mut array_set_signature = module.make_signature();
        array_set_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        array_set_signature.returns.push(AbiParam::new(types::I32));
        let array_set_id = module.declare_function("hl_cranelift_array_set", Linkage::Import, &array_set_signature)
            .map_err(|error| error.to_string())?;
        let mut string_new_signature = module.make_signature();
        string_new_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        string_new_signature.returns.push(AbiParam::new(types::I32));
        let string_new_id = module.declare_function("hl_cranelift_string_new", Linkage::Import, &string_new_signature)
            .map_err(|error| error.to_string())?;
        let mut string_len_signature = module.make_signature();
        string_len_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        string_len_signature.returns.push(AbiParam::new(types::I32));
        let string_len_id = module.declare_function("hl_cranelift_string_len", Linkage::Import, &string_len_signature)
            .map_err(|error| error.to_string())?;
        let mut string_index_signature = module.make_signature();
        string_index_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        string_index_signature.returns.push(AbiParam::new(types::I32));
        let string_index_id = module.declare_function("hl_cranelift_string_index", Linkage::Import, &string_index_signature)
            .map_err(|error| error.to_string())?;

        let mut map_new_signature = module.make_signature();
        map_new_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        map_new_signature.returns.push(AbiParam::new(types::I32));
        let map_new_id = module.declare_function("hl_cranelift_map_new", Linkage::Import, &map_new_signature)
            .map_err(|error| error.to_string())?;
        let mut map_clone_signature = module.make_signature();
        map_clone_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        map_clone_signature.returns.push(AbiParam::new(types::I32));
        let map_clone_id = module.declare_function("hl_cranelift_map_clone", Linkage::Import, &map_clone_signature)
            .map_err(|error| error.to_string())?;
        let mut map_len_signature = module.make_signature();
        map_len_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        map_len_signature.returns.push(AbiParam::new(types::I32));
        let map_len_id = module.declare_function("hl_cranelift_map_len", Linkage::Import, &map_len_signature)
            .map_err(|error| error.to_string())?;
        let mut map_get_signature = module.make_signature();
        map_get_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        map_get_signature.returns.push(AbiParam::new(types::I32));
        let map_get_id = module.declare_function("hl_cranelift_map_get", Linkage::Import, &map_get_signature)
            .map_err(|error| error.to_string())?;

        let mut map_set_signature = module.make_signature();
        map_set_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        map_set_signature.returns.push(AbiParam::new(types::I32));
        let map_set_id = module.declare_function("hl_cranelift_map_set", Linkage::Import, &map_set_signature)
            .map_err(|error| error.to_string())?;
        let mut record_error_signature = module.make_signature();
        record_error_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(types::I32)]);
        record_error_signature.returns.push(AbiParam::new(types::I32));
        let record_error_id = module.declare_function("hl_cranelift_context_record_error", Linkage::Import, &record_error_signature)
            .map_err(|error| error.to_string())?;
        let mut print_signature = module.make_signature();
        print_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        print_signature.returns.push(AbiParam::new(types::I32));
        let print_id = module.declare_function("hl_cranelift_print", Linkage::Import, &print_signature)
            .map_err(|error| error.to_string())?;
        let mut io_read_line_signature = module.make_signature();
        io_read_line_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        io_read_line_signature.returns.push(AbiParam::new(types::I32));
        let io_read_line_id = module.declare_function("hl_cranelift_io_read_line", Linkage::Import, &io_read_line_signature)
            .map_err(|error| error.to_string())?;
        let mut fs_read_signature = module.make_signature();
        fs_read_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        fs_read_signature.returns.push(AbiParam::new(types::I32));
        let fs_read_id = module.declare_function("hl_cranelift_fs_read", Linkage::Import, &fs_read_signature)
            .map_err(|error| error.to_string())?;
        let mut fs_write_signature = module.make_signature();
        fs_write_signature.params.extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
        fs_write_signature.returns.push(AbiParam::new(types::I32));
        let fs_write_id = module.declare_function("hl_cranelift_fs_write", Linkage::Import, &fs_write_signature)
            .map_err(|error| error.to_string())?;

        Some((array_new_id, array_clone_id, array_len_id, array_get_id, array_set_id, string_new_id, string_len_id, string_index_id, map_new_id, map_clone_id, map_len_id, map_get_id, map_set_id, record_error_id, print_id, io_read_line_id, fs_read_id, fs_write_id))
    } else {
        None
    };

    let mut function_refs = HashMap::new();
    let mut signatures = HashMap::new();
    for function in &program.functions {
        let mut signature = module.make_signature();
        signature.params.push(AbiParam::new(pointer_type)); // hidden HlCraneliftContext*
        if matches!(returns[&function.id], ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString) {
            signature.params.push(AbiParam::new(pointer_type)); // hidden HlCraneliftValue* aggregate return slot
        }
        for _ in &function_captures[&function.id] { signature.params.push(AbiParam::new(pointer_type)); }
        for parameter in &parameter_types[&function.id] {
            let abi_type = match parameter {
                ValueType::Number => types::F64,
                ValueType::Bool => types::I8,
                ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String |
                ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => pointer_type,
            };
            signature.params.push(AbiParam::new(abi_type));
        }
        signature.returns.push(AbiParam::new(types::F64));
        let id = module.declare_function(
            &format!("hl_fn_{}", function.id.0),
            Linkage::Export,
            &signature,
        ).map_err(|error| error.to_string())?;
        function_refs.insert(function.id, id);
        signatures.insert(function.id, signature);
    }

    let target = module.target_config();
    for function in &program.functions {
        let mut context = module.make_context();
        context.func.signature = signatures[&function.id].clone();
        let mut builder_context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            builder.seal_block(entry);

            let local_function_refs: HashMap<_, _> = function_refs.iter()
                .map(|(id, function_ref)| (*id, module.declare_func_in_func(*function_ref, builder.func)))
                .collect();
            let runtime_helpers = runtime_helper_ids.map(|(array_new_id, array_clone_id, array_len_id, array_get_id, array_set_id, string_new_id, string_len_id, string_index_id, map_new_id, map_clone_id, map_len_id, map_get_id, map_set_id, record_error_id, print_id, io_read_line_id, fs_read_id, fs_write_id)| RuntimeFunctionRefs {
                array_new: module.declare_func_in_func(array_new_id, builder.func),
                array_clone: module.declare_func_in_func(array_clone_id, builder.func),
                array_len: module.declare_func_in_func(array_len_id, builder.func),
                array_get: module.declare_func_in_func(array_get_id, builder.func),
                array_set: module.declare_func_in_func(array_set_id, builder.func),
                string_new: module.declare_func_in_func(string_new_id, builder.func),
                string_len: module.declare_func_in_func(string_len_id, builder.func),
                string_index: module.declare_func_in_func(string_index_id, builder.func),
                map_new: module.declare_func_in_func(map_new_id, builder.func),
                map_clone: module.declare_func_in_func(map_clone_id, builder.func),
                map_len: module.declare_func_in_func(map_len_id, builder.func),
                map_get: module.declare_func_in_func(map_get_id, builder.func),
                map_set: module.declare_func_in_func(map_set_id, builder.func),
                record_error: module.declare_func_in_func(record_error_id, builder.func),
                print: module.declare_func_in_func(print_id, builder.func),
                io_read_line: module.declare_func_in_func(io_read_line_id, builder.func),
                fs_read: module.declare_func_in_func(fs_read_id, builder.func),
                fs_write: module.declare_func_in_func(fs_write_id, builder.func),
            });
            let activation = &memory.function_activations[&function.id];
            let parameters = builder.block_params(entry).to_vec();
            let runtime_context = parameters[0];
            let function_return_type = returns[&function.id];
            let aggregate_return = matches!(function_return_type, ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString);
            let return_output_pointer = if aggregate_return { Some(parameters[1]) } else { None };
            let mut values = Values::new();
            let mut cell_ptrs = HashMap::new();
            // Materialize the frame slots assigned by FunctionActivationPlan.
            // Aggregate bindings store their 16-byte HlCraneliftValue in these slots.
            let mut frame_slot_pointers = HashMap::new();
            let mut planned_frame_pointers = HashMap::new();
            for (binding, slot_index) in &activation.frame_slots {
                let pointer = if let Some(pointer) = frame_slot_pointers.get(slot_index).copied() {
                    pointer
                } else {
                    let slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
                    let pointer = builder.ins().stack_addr(pointer_type, slot, 0);
                    frame_slot_pointers.insert(*slot_index, pointer);
                    pointer
                };
                planned_frame_pointers.insert(*binding, pointer);
            }
            let mut argument_index = if aggregate_return { 2usize } else { 1usize };
            for captured in &function_captures[&function.id] {
                cell_ptrs.insert(*captured, parameters[argument_index]);
                argument_index += 1;
            }
            // Allocate captured cells in the deterministic FunctionActivationPlan order.
            for binding in &activation.captured_cells {
                let stack_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let pointer = builder.ins().stack_addr(pointer_type, stack_slot, 0);
                cell_ptrs.insert(*binding, pointer);
            }
            let mut planned_parameters = Vec::with_capacity(activation.parameter_slots.len());
            for _destination in &activation.parameter_slots {
                planned_parameters.push(parameters[argument_index]);
                argument_index += 1;
            }
            for (parameter_index, binding) in function.params.iter().enumerate() {
                let value = planned_parameters[parameter_index];
                let value_type = parameter_types[&function.id][parameter_index];
                if activation.cell_slots.contains_key(binding) {
                    if value_type != ValueType::Number {
                        return Err("Los parámetros agregados/bool capturados aún no están soportados".into());
                    }
                    let pointer = cell_ptrs.get(binding).copied()
                        .ok_or_else(|| format!("Falta celda planificada para parámetro {}", binding.0))?;
                    builder.ins().store(MemFlagsData::new(), value, pointer, 0);
                    values.insert(*binding, TypedValue { value, ty: ValueType::Number });
                } else if matches!(value_type,
                    ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String |
                    ValueType::MapNumber | ValueType::MapBool | ValueType::MapString
                ) {
                    let destination = planned_frame_pointers.get(binding).copied()
                        .ok_or_else(|| format!("Parámetro agregado {} sin slot en FunctionActivationPlan", binding.0))?;
                    if value_type == ValueType::String {
                        for (offset, ty) in [(0, types::I32), (4, types::I32), (8, types::I64)] {
                            let part = builder.ins().load(ty, MemFlagsData::new(), value, offset);
                            builder.ins().store(MemFlagsData::new(), part, destination, offset);
                        }
                    } else {
                        let helpers = runtime_helpers.as_ref().ok_or_else(|| "Runtime Cranelift de parámetros agregados no declarado".to_string())?;
                        let clone_helper = match value_type {
                            ValueType::ArrayNumber | ValueType::ArrayBool => helpers.array_clone,
                            ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => helpers.map_clone,
                            _ => unreachable!(),
                        };
                        let call = builder.ins().call(clone_helper, &[runtime_context, value, destination]);
                        let status = builder.inst_results(call)[0];
                        record_runtime_status(&mut builder, runtime_context, status, helpers);
                    }
                    values.insert(*binding, TypedValue { value: destination, ty: value_type });
                } else {
                    values.insert(*binding, TypedValue { value, ty: value_type });
                }
            }

            let result = match &function.body.expression {
                Some(expression) => Some(lower_expression_with_calls(
                    &mut builder, runtime_context, expression, &values, &bindings, &returns, &parameter_types, &local_function_refs,
                    &arities, &cell_ptrs, &function_captures, runtime_helpers.as_ref(), pointer_type
                )?),
                None => {
                    let mut loops: Vec<LoopBlocks> = Vec::new();
                    let mut lower_expr = |builder: &mut FunctionBuilder<'_>, expression: &Expression, values: &Values| {
                        lower_expression_with_calls(
                            builder, runtime_context, expression, values, &bindings, &returns, &parameter_types, &local_function_refs,
                            &arities, &cell_ptrs, &function_captures, runtime_helpers.as_ref(), pointer_type
                        )
                    };
                    let mut write_binding = |builder: &mut FunctionBuilder<'_>, binding: BindingId, lowered: TypedValue, values: &mut Values| {
                        if let Some(pointer) = cell_ptrs.get(&binding).copied() {
                            if lowered.ty != ValueType::Number {
                                return Err("Las celdas compartidas Cranelift de esta fase requieren number".into());
                            }
                            builder.ins().store(MemFlagsData::new(), lowered.value, pointer, 0);
                        } else if matches!(lowered.ty, ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString) {
                            if let Some(previous) = values.get(&binding) {
                                if previous.ty != lowered.ty {
                                    return Err("Cambio de tipo en asignación Cranelift".into());
                                }
                            }
                            let destination = planned_frame_pointers.get(&binding).copied()
                                .ok_or_else(|| format!("Binding de array {} sin slot en FunctionActivationPlan", binding.0))?;
                            for (offset, ty) in [(0, types::I32), (4, types::I32), (8, types::I64)] {
                                let part = builder.ins().load(ty, MemFlagsData::new(), lowered.value, offset);
                                builder.ins().store(MemFlagsData::new(), part, destination, offset);
                            }
                            values.insert(binding, TypedValue { value: destination, ty: lowered.ty });
                        } else {
                            if let Some(previous) = values.get(&binding) {
                                if previous.ty != lowered.ty {
                                    return Err("Cambio de tipo en asignación Cranelift".into());
                                }
                            }
                            values.insert(binding, lowered);
                        }
                        Ok(())
                    };
                    let mut write_index = |builder: &mut FunctionBuilder<'_>, binding: BindingId, indices: &[Expression], value: &Expression, values: &mut Values| {
                        let helpers = runtime_helpers.as_ref()
                            .ok_or_else(|| "Runtime Cranelift de agregados no declarado".to_string())?;
                        lower_index_assignment(
                            builder, runtime_context, binding, indices, value, values,
                            &bindings, &returns, &parameter_types, &local_function_refs, &arities, &cell_ptrs,
                            &function_captures, helpers, pointer_type
                        )
                    };
                    let mut return_value = |builder: &mut FunctionBuilder<'_>, value: TypedValue| {
                        emit_function_return(builder, value, function_return_type, return_output_pointer)
                    };
                    let mut print_value = |builder: &mut FunctionBuilder<'_>, value: TypedValue| {
                        let helpers = runtime_helpers.as_ref()
                            .ok_or_else(|| "Runtime Cranelift de salida no declarado".to_string())?;
                        lower_print_value(builder, runtime_context, value, helpers, pointer_type)
                    };
                    let reachable = lower_statements_with(
                        &mut builder, &function.body.statements, &mut values, &mut loops,
                        &mut lower_expr, &mut write_binding, &mut write_index, &mut return_value, &mut print_value
                    )?;
                    if reachable {
                        if aggregate_return {
                            return Err("Una función que devuelve un agregado debe retornar en todas las rutas".into());
                        }
                        Some(TypedValue { value: builder.ins().f64const(0.0), ty: ValueType::Number })
                    } else {
                        None
                    }
                }
            };
            if let Some(result) = result {
                emit_function_return(&mut builder, result, function_return_type, return_output_pointer)?;
            }
            builder.finalize(target);
        }
        module.define_function(function_refs[&function.id], &mut context)
            .map_err(|error| format!("No se pudo definir FunctionId {}: {error}", function.id.0))?;
        module.clear_context(&mut context);
    }


    // Compile the module-level body into the same object as its statically
    // declared functions. Module aggregates reuse the exact runtime helpers and
    // value-copy rules already used by function activations. I/O remains a
    // separate builtin/output contract and is intentionally not implemented here.
    let mut entry_signature = module.make_signature();
    entry_signature.params.push(AbiParam::new(pointer_type)); // HlCraneliftContext*
    entry_signature.returns.push(AbiParam::new(types::F64));
    let entry_id = module.declare_function("hl_entry", Linkage::Export, &entry_signature)
        .map_err(|error| error.to_string())?;
    let mut entry_context = module.make_context();
    entry_context.func.signature = entry_signature;
    let mut entry_builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut entry_context.func, &mut entry_builder_context);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        let runtime_context = builder.block_params(entry)[0];
        let local_function_refs: HashMap<_, _> = function_refs.iter()
            .map(|(id, function_ref)| (*id, module.declare_func_in_func(*function_ref, builder.func)))
            .collect();
        let runtime_helpers = runtime_helper_ids.map(|(array_new_id, array_clone_id, array_len_id, array_get_id, array_set_id, string_new_id, string_len_id, string_index_id, map_new_id, map_clone_id, map_len_id, map_get_id, map_set_id, record_error_id, print_id, io_read_line_id, fs_read_id, fs_write_id)| RuntimeFunctionRefs {
            array_new: module.declare_func_in_func(array_new_id, builder.func),
            array_clone: module.declare_func_in_func(array_clone_id, builder.func),
            array_len: module.declare_func_in_func(array_len_id, builder.func),
            array_get: module.declare_func_in_func(array_get_id, builder.func),
            array_set: module.declare_func_in_func(array_set_id, builder.func),
            string_new: module.declare_func_in_func(string_new_id, builder.func),
            string_len: module.declare_func_in_func(string_len_id, builder.func),
            string_index: module.declare_func_in_func(string_index_id, builder.func),
            map_new: module.declare_func_in_func(map_new_id, builder.func),
            map_clone: module.declare_func_in_func(map_clone_id, builder.func),
            map_len: module.declare_func_in_func(map_len_id, builder.func),
            map_get: module.declare_func_in_func(map_get_id, builder.func),
            map_set: module.declare_func_in_func(map_set_id, builder.func),
            record_error: module.declare_func_in_func(record_error_id, builder.func),
                print: module.declare_func_in_func(print_id, builder.func),
                io_read_line: module.declare_func_in_func(io_read_line_id, builder.func),
                fs_read: module.declare_func_in_func(fs_read_id, builder.func),
                fs_write: module.declare_func_in_func(fs_write_id, builder.func),
        });
        let mut values = Values::new();
        let mut cell_ptrs = HashMap::new();
        let mut loops = Vec::<LoopBlocks>::new();
        let mut lower_expr = |builder: &mut FunctionBuilder<'_>, expression: &Expression, values: &Values| {
            lower_expression_with_calls(
                builder, runtime_context, expression, values, &bindings, &returns, &parameter_types,
                &local_function_refs, &arities, &cell_ptrs, &function_captures,
                runtime_helpers.as_ref(), pointer_type
            )
        };
        let mut write_binding = |builder: &mut FunctionBuilder<'_>, binding: BindingId, lowered: TypedValue, values: &mut Values| {
            if let Some(previous) = values.get(&binding) {
                if previous.ty != lowered.ty {
                    return Err("Cambio de tipo en binding de módulo Cranelift".into());
                }
            }
            if matches!(lowered.ty,
                ValueType::ArrayNumber | ValueType::ArrayBool |
                ValueType::MapNumber | ValueType::MapBool | ValueType::MapString |
                ValueType::String
            ) {
                let helpers = runtime_helpers.as_ref()
                    .ok_or_else(|| "Runtime Cranelift de agregados no declarado".to_string())?;
                let destination = if let Some(previous) = values.get(&binding) {
                    previous.value
                } else {
                    let slot = builder.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot, 16, 3,
                    ));
                    builder.ins().stack_addr(pointer_type, slot, 0)
                };
                let stored = match lowered.ty {
                    ValueType::ArrayNumber | ValueType::ArrayBool =>
                        clone_array_value(builder, runtime_context, lowered.value, lowered.ty, helpers, pointer_type),
                    ValueType::MapNumber | ValueType::MapBool | ValueType::MapString =>
                        clone_map_value(builder, runtime_context, lowered.value, lowered.ty, helpers, pointer_type),
                    ValueType::String => {
                        for (offset, ty) in [(0, types::I32), (4, types::I32), (8, types::I64)] {
                            let part = builder.ins().load(ty, MemFlagsData::new(), lowered.value, offset);
                            builder.ins().store(MemFlagsData::new(), part, destination, offset);
                        }
                        values.insert(binding, TypedValue { value: destination, ty: lowered.ty });
                        return Ok(());
                    }
                    _ => unreachable!(),
                };
                for (offset, ty) in [(0, types::I32), (4, types::I32), (8, types::I64)] {
                    let part = builder.ins().load(ty, MemFlagsData::new(), stored.value, offset);
                    builder.ins().store(MemFlagsData::new(), part, destination, offset);
                }
                values.insert(binding, TypedValue { value: destination, ty: lowered.ty });
            } else {
                values.insert(binding, lowered);
            }
            Ok(())
        };
        let mut write_index = |builder: &mut FunctionBuilder<'_>, binding: BindingId, indices: &[Expression], value: &Expression, values: &mut Values| {
            let helpers = runtime_helpers.as_ref()
                .ok_or_else(|| "Runtime Cranelift de agregados no declarado".to_string())?;
            lower_index_assignment(
                builder, runtime_context, binding, indices, value, values,
                &bindings, &returns, &parameter_types, &local_function_refs, &arities, &cell_ptrs,
                &function_captures, helpers, pointer_type
            )
        };
        let mut return_value = |builder: &mut FunctionBuilder<'_>, value: TypedValue| {
            if value.ty != ValueType::Number {
                return Err("El entrypoint Cranelift inicial solo puede devolver number".into());
            }
            builder.ins().return_(&[value.value]);
            Ok(())
        };
        let reachable = lower_statements_with(
            &mut builder, &program.statements, &mut values, &mut loops,
            &mut lower_expr, &mut write_binding, &mut write_index, &mut return_value,
            &mut |builder: &mut FunctionBuilder<'_>, value: TypedValue| {
                let helpers = runtime_helpers.as_ref()
                    .ok_or_else(|| "Runtime Cranelift de salida no declarado".to_string())?;
                lower_print_value(builder, runtime_context, value, helpers, pointer_type)
            }
        )?;
        if reachable {
            let zero = builder.ins().f64const(0.0);
            builder.ins().return_(&[zero]);
        }
        builder.finalize(target);
    }
    module.define_function(entry_id, &mut entry_context)
        .map_err(|error| format!("No se pudo definir hl_entry: {error}"))?;
    module.clear_context(&mut entry_context);

    let bytes = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, bytes).map_err(|error| format!("No se pudo escribir objeto Cranelift: {error}"))
}

#[cfg(test)]
mod tests {
    use super::emit_function_object;
    use crate::{hir, lexer::Lexer, memory, parser::Parser};
    use std::{path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn run_function(source: &str, function_id: u32, argument: f64) -> f64 {
        use std::{ffi::{c_void, CString}, os::unix::ffi::OsStrExt, process::Command};

        let object = compile(source);
        let shared = object.with_extension("so");
        let link = Command::new("cc")
            .args(["-shared", "-o"])
            .arg(&shared)
            .arg(&object)
            .output()
            .expect("invoke system linker for Cranelift object");
        assert!(link.status.success(), "link failed: {}", String::from_utf8_lossy(&link.stderr));

        #[link(name = "dl")]
        unsafe extern "C" {
            fn dlopen(filename: *const i8, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const i8) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> i32;
        }

        let filename = CString::new(shared.as_os_str().as_bytes()).unwrap();
        let symbol = CString::new(format!("hl_fn_{function_id}")).unwrap();
        let handle = unsafe { dlopen(filename.as_ptr(), 2) };
        assert!(!handle.is_null(), "dlopen failed for Cranelift function object");
        let address = unsafe { dlsym(handle, symbol.as_ptr()) };
        assert!(!address.is_null(), "missing exported function symbol");
        let function: extern "C" fn(*mut c_void, f64) -> f64 = unsafe { std::mem::transmute(address) };
        let result = function(core::ptr::null_mut(), argument);
        unsafe { dlclose(handle); }
        let _ = std::fs::remove_file(shared);
        let _ = std::fs::remove_file(object);
        result
    }

    fn compile(source: &str) -> PathBuf {
        let mut lexer = Lexer::new(source.to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let ast = parser.parse_program().unwrap();
        let program = hir::lower(&ast).unwrap();
        let plan = memory::plan(&program);
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-functions-{}-{}.o",
            std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        emit_function_object(&program, &plan, &path).expect("emit function object");
        path
    }


    #[test]
    fn standard_library_builtins_lower_to_standalone_runtime_imports() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let object = compile("let line = io_read_line(); let data = fs_read(\"input.txt\"); let ok = fs_write(\"output.txt\", data); print line;");
            let symbols = std::process::Command::new("nm")
                .arg("-u")
                .arg(&object)
                .output()
                .expect("inspect generated object imports");
            assert!(symbols.status.success(), "nm failed: {}", String::from_utf8_lossy(&symbols.stderr));
            let undefined = String::from_utf8_lossy(&symbols.stdout);
            for symbol in ["hl_cranelift_io_read_line", "hl_cranelift_fs_read", "hl_cranelift_fs_write"] {
                assert!(undefined.contains(symbol), "missing builtin runtime import {symbol}: {undefined}");
            }
            let _ = std::fs::remove_file(object);
        }
    }

    #[test]
    #[ignore = "requires the standalone Cranelift runtime; invoked explicitly by CI"]
    fn module_entrypoint_calls_numeric_and_boolean_functions() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            use crate::hir::{ExprId, ExprKind, Expression, StmtId, StmtKind, Statement};
            use std::{ffi::{c_void, CString}, os::unix::ffi::OsStrExt, process::Command};

            let source = "let positive = |x| x > 0; print 12.5; print positive(41); print \"aé🙂\"; let result = positive(41) ? 42 : 0;";
            let mut lexer = Lexer::new(source.to_string());
            let tokens = lexer.tokenize().unwrap();
            let mut parser = Parser::new(tokens);
            let ast = parser.parse_program().unwrap();
            let mut program = hir::lower(&ast).unwrap();
            let result_binding = program.bindings.iter()
                .find(|binding| binding.name == "result")
                .expect("module result binding")
                .id;
            // Exercise aggregate Print through the actual generated module entrypoint.
            program.statements.push(Statement {
                id: StmtId(89_998),
                kind: StmtKind::Print(Expression {
                    id: ExprId(89_998),
                    kind: ExprKind::Array(vec![
                        Expression { id: ExprId(89_998), kind: ExprKind::Number(1.0) },
                        Expression { id: ExprId(89_999), kind: ExprKind::Number(2.0) },
                    ]),
                }),
            });
            program.statements.push(Statement {
                id: StmtId(89_997),
                kind: StmtKind::Print(Expression {
                    id: ExprId(89_997),
                    kind: ExprKind::Map(vec![(
                        Expression { id: ExprId(89_996), kind: ExprKind::String("k".into()) },
                        Expression { id: ExprId(89_995), kind: ExprKind::Number(3.0) },
                    )]),
                }),
            });
            // Reuse the same synthetic module-return convention as the existing
            // control-flow differential tests, without changing source syntax.
            program.statements.push(Statement {
                id: StmtId(90_000),
                kind: StmtKind::Return(Expression {
                    id: ExprId(90_000),
                    kind: ExprKind::Read(result_binding),
                }),
            });
            let plan = memory::plan(&program);
            let object = std::env::temp_dir().join(format!(
                "hacklang-cranelift-module-entry-{}-{}.o",
                std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            emit_function_object(&program, &plan, &object).expect("emit module and functions");
            let runtime_dir = std::env::current_dir()
                .expect("repository working directory")
                .join("target/cranelift-runtime/release");
            let runtime = runtime_dir.join("libhacklang_cranelift_runtime.so");
            assert!(runtime.is_file(), "standalone runtime was not built: {}", runtime.display());
            let shared = object.with_extension("so");
            let link = Command::new("ld")
                .arg("-shared")
                .arg("-o")
                .arg(&shared)
                .arg(&object)
                .arg("-L")
                .arg(&runtime_dir)
                .arg("-lhacklang_cranelift_runtime")
                .arg("-rpath")
                .arg(&runtime_dir)
                .output()
                .expect("link Cranelift module object against standalone runtime");
            assert!(link.status.success(), "link failed: {}", String::from_utf8_lossy(&link.stderr));

            #[link(name = "dl")]
            unsafe extern "C" {
                fn dlopen(filename: *const i8, flags: i32) -> *mut c_void;
                fn dlsym(handle: *mut c_void, symbol: *const i8) -> *mut c_void;
                fn dlclose(handle: *mut c_void) -> i32;
            }
            let filename = CString::new(shared.as_os_str().as_bytes()).unwrap();
            let symbol = CString::new("hl_entry").unwrap();
            let handle = unsafe { dlopen(filename.as_ptr(), 2) };
            assert!(!handle.is_null(), "dlopen failed for module object");
            let address = unsafe { dlsym(handle, symbol.as_ptr()) };
            assert!(!address.is_null(), "missing hl_entry symbol");
            let entry: extern "C" fn(*mut c_void) -> f64 = unsafe { std::mem::transmute(address) };
            let mut runtime_context = core::ptr::null_mut();
            assert_eq!(
                crate::cranelift_runtime_value::hl_cranelift_context_create(
                    10_000, 1_048_576, &mut runtime_context
                ),
                crate::cranelift_runtime_value::HL_RUNTIME_OK
            );
            assert_eq!(entry(runtime_context.cast::<c_void>()), 42.0);
            let mut native_output = [0u8; 256];
            let mut native_output_length = 0usize;
            assert_eq!(
                crate::cranelift_runtime_value::hl_cranelift_context_output_copy(
                    runtime_context, native_output.as_mut_ptr(), native_output.len(),
                    &mut native_output_length
                ),
                crate::cranelift_runtime_value::HL_RUNTIME_OK
            );
            assert_eq!(&native_output[..native_output_length], "12.5\ntrue\naé🙂\nArray([Number(1.0), Number(2.0)])\nMap([(String(\"k\"), Number(3.0))])\n".as_bytes());
            assert_eq!(
                crate::cranelift_runtime_value::hl_cranelift_context_destroy(runtime_context),
                crate::cranelift_runtime_value::HL_RUNTIME_OK
            );
            // Differential check: the interpreter must produce the same module binding.
            let mut evaluator = crate::evaluador::Evaluator::new();
            evaluator.evaluate(&ast).expect("evaluate source with interpreter");
            assert_eq!(
                evaluator.get_var("result"),
                Some(&crate::evaluador::Value::Number(42.0))
            );
            unsafe { dlclose(handle); }
            let _ = std::fs::remove_file(shared);
            let _ = std::fs::remove_file(object);
        }
    }

    #[test]
    fn executes_numeric_function_with_an_independent_activation() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_function("let inc = |x| x + 1;", 0, 41.0), 42.0);
    }

    #[test]
    fn executes_boolean_function_and_direct_call() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            run_function(
                "let positive = |x| x > 0; let choose = |x| positive(x) ? x : 0 - x;",
                1,
                -5.0,
            ),
            5.0,
        );
    }

    #[test]
    fn executes_recursive_function_calls() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            run_function("let factorial = |n| n < 2 ? 1 : n * factorial(n - 1);", 0, 5.0),
            120.0,
        );
    }

    #[test]
    fn nested_closures_share_a_mutable_capture_cell_across_calls() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            run_function(
                "let factory = |x| (let add = |y| (x = x + y; return x;); return add(1) + add(2););",
                0,
                10.0,
            ),
            24.0,
        );
    }

    #[test]
    fn rejects_mutable_captures_instead_of_copying_them() {
        let mut lexer = Lexer::new("let outer = 3; let read_outer = |x| outer + x;".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let ast = parser.parse_program().unwrap();
        let program = hir::lower(&ast).unwrap();
        let plan = memory::plan(&program);
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-capture-{}.o", std::process::id()));
        assert!(emit_function_object(&program, &plan, &path).unwrap_err().contains("captura BindingId"));
        let _ = std::fs::remove_file(path);
    }


    #[test]
    fn sibling_closures_share_the_same_mutable_capture_cell() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            run_function(
                "let factory = |x| (let add = |y| (x = x + y; return x;); let read = |y| (return x + y;); return add(1) + read(2););",
                0,
                10.0,
            ),
            24.0,
        );
    }

    #[test]
    fn rejects_capture_from_a_non_parent_activation() {
        let source = "let outer = |x| (let middle = |y| (let inner = |z| x + z; return inner(1);); return middle(2););";
        let mut lexer = Lexer::new(source.to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let ast = parser.parse_program().unwrap();
        let program = hir::lower(&ast).unwrap();
        let plan = memory::plan(&program);
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-grandparent-{}.o", std::process::id()));
        let error = emit_function_object(&program, &plan, &path).unwrap_err();
        assert!(error.contains("fuera de su activación padre"), "{error}");
        assert!(!path.exists(), "rejected program must not leave a partial object");
    }

    #[test]
    fn rejects_calls_with_the_wrong_arity() {
        let source = "let inc = |x| x + 1; let caller = |y| (return inc(););";
        let mut lexer = Lexer::new(source.to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let ast = parser.parse_program().unwrap();
        let program = hir::lower(&ast).unwrap();
        let plan = memory::plan(&program);
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-arity-{}.o", std::process::id()));
        let error = emit_function_object(&program, &plan, &path).unwrap_err();
        assert!(error.contains("esperaba 1 argumentos y recibió 0"), "{error}");
        assert!(!path.exists(), "rejected program must not leave a partial object");
    }


    #[test]
    fn rejects_unsupported_aggregate_literal_shapes_without_partial_objects() {
        let cases = [
            (
                "let values = [[1]]; print values;",
                "literales homogéneos number/bool",
            ),
            (
                "let values = [1, true]; print values;",
                "deben ser homogéneos",
            ),
            (
                "let values = @(\"nested\": [1]); print values;",
                "literales homogéneos number/bool/string",
            ),
            (
                "let values = @(\"number\": 1, \"boolean\": true); print values;",
                "deben ser homogéneos",
            ),
        ];

        for (index, (source, expected_error)) in cases.into_iter().enumerate() {
            let mut lexer = Lexer::new(source.to_string());
            let tokens = lexer.tokenize().unwrap();
            let mut parser = Parser::new(tokens);
            let ast = parser.parse_program().unwrap();
            let program = hir::lower(&ast).unwrap();
            let plan = memory::plan(&program);
            let path = std::env::temp_dir().join(format!(
                "hacklang-cranelift-unsupported-aggregate-{}-{index}.o",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            let error = emit_function_object(&program, &plan, &path)
                .expect_err("unsupported aggregate shape must be rejected");
            assert!(error.contains(expected_error), "unexpected diagnostic: {error}");
            assert!(!path.exists(), "rejected program must not leave a partial object");
        }
    }

    #[test]
    fn rejects_returning_a_closure_value() {
        let source = "let factory = |x| (let inner = |y| x + y; return inner;);";
        let mut lexer = Lexer::new(source.to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let ast = parser.parse_program().unwrap();
        let program = hir::lower(&ast).unwrap();
        let plan = memory::plan(&program);
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-escape-{}.o", std::process::id()));
        assert!(emit_function_object(&program, &plan, &path).is_err());
        assert!(!path.exists(), "escaping closure must not leave a partial object");
    }
    #[test]
    fn lowers_if_else_and_early_returns_inside_function_bodies() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert_eq!(run_function(
                "let choose = |x| (if (x > 0) (return 11;) else (return 22;));",
                0, 3.0
            ), 11.0);
            assert_eq!(run_function(
                "let choose = |x| (if (x > 0) (return 11;) else (return 22;));",
                0, -3.0
            ), 22.0);
        }
    }

    #[test]
    fn lowers_loop_control_and_calls_in_function_conditions() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_function(
            "let positive = |x| x > 0; let sum = |n| (let i = 0; let total = 0; while (positive(n - i)) (i = i + 1; if (i ~ 3) (continue;); if (i ~ 6) (break;); total = total + i;); return total;);",
            1, 8.0
        ), 12.0);
    }


    #[test]
    fn shares_mutable_capture_cells_across_branches_and_nested_blocks() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            run_function(
                "let factory = |x| (let mutate = |flag| (if (flag > 0) (x = x + 1;) else (x = x + 2;); (x = x + 3;); return x;); return mutate(1) + mutate(0););",
                0,
                10.0,
            ),
            33.0,
        );
    }

    #[test]
    fn shares_mutable_capture_cells_across_loop_iterations() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            run_function(
                "let factory = |x| (let increment = |n| (while (n > 0) (x = x + 1; n = n - 1;); return x;); return increment(3););",
                0,
                10.0,
            ),
            13.0,
        );
    }

    #[test]
    fn supports_one_returning_branch_and_boolean_return_in_function_body() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert_eq!(
                run_function(
                    "let choose = |x| (if (x > 0) (return true;); return false;);",
                    0,
                    1.0,
                ),
                1.0,
            );
            assert_eq!(
                run_function(
                    "let choose = |x| (if (x > 0) (return true;); return false;);",
                    0,
                    -1.0,
                ),
                0.0,
            );
        }
    }

}
