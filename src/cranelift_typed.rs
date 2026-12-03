//! Typed expression lowering for the isolated Cranelift backend.
//!
//! This module deliberately emits only an object file and is not wired into
//! `hl build`. It reuses the existing HIR and supports Number/Bool values,
//! numeric arithmetic/comparisons, and ternary expressions.

use std::{collections::HashMap, path::Path};

use cranelift_codegen::ir::{condcodes::{FloatCC, IntCC}, types, AbiParam, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueType {
    Number,
    Bool,
    ArrayNumber,
    ArrayBool,
    String,
    MapNumber,
    MapBool,
    MapString,
}

#[derive(Clone, Copy)]
pub(crate) struct TypedValue {
    pub(crate) value: cranelift_codegen::ir::Value,
    pub(crate) ty: ValueType,
}

pub(crate) type Values = HashMap<crate::hir::BindingId, TypedValue>;

/// Shared expression lowering used by both the typed-expression and control-flow
/// emitters. Bindings are supplied by the caller so expression semantics cannot
/// drift between the two isolated Cranelift entry points.
pub(crate) fn lower_expression(
    builder: &mut FunctionBuilder<'_>,
    expression: &crate::hir::Expression,
    values: &Values,
) -> Result<TypedValue, String> {
    use crate::hir::{BinaryOp, ExprKind};

    match &expression.kind {
        ExprKind::Number(value) if value.is_finite() => Ok(TypedValue {
            value: builder.ins().f64const(*value),
            ty: ValueType::Number,
        }),
        ExprKind::Number(_) => Err("NaN e infinito en el backend Cranelift aún no están soportados".into()),
        ExprKind::Bool(value) => Ok(TypedValue {
            value: builder.ins().iconst(types::I8, i64::from(*value)),
            ty: ValueType::Bool,
        }),
        ExprKind::Read(binding) => values.get(binding).copied()
            .ok_or_else(|| format!("Binding Cranelift {:?} no inicializado", binding)),
        ExprKind::Binary { op, left, right } => {
            let left = lower_expression(builder, left, values)?;
            let right = lower_expression(builder, right, values)?;
            if left.ty != right.ty {
                return Err(format!(
                    "Tipos incompatibles en operación Cranelift: {:?} y {:?}",
                    left.ty, right.ty
                ));
            }

            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                    if left.ty != ValueType::Number {
                        return Err("La aritmética Cranelift requiere operandos number".into());
                    }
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
                    if left.ty != ValueType::Number {
                        return Err("Las comparaciones Cranelift de esta fase requieren number".into());
                    }
                    let condition = match op {
                        BinaryOp::Less => FloatCC::LessThan,
                        BinaryOp::Greater => FloatCC::GreaterThan,
                        BinaryOp::Equal => FloatCC::Equal,
                        BinaryOp::NotEqual => FloatCC::NotEqual,
                        _ => unreachable!(),
                    };
                    let predicate = builder.ins().fcmp(condition, left.value, right.value);
                    let one = builder.ins().iconst(types::I8, 1);
                    let zero = builder.ins().iconst(types::I8, 0);
                    let value = builder.ins().select(predicate, one, zero);
                    Ok(TypedValue { value, ty: ValueType::Bool })
                }
            }
        }
        ExprKind::Ternary { condition, when_true, when_false } => {
            let condition = lower_expression(builder, condition, values)?;
            if condition.ty != ValueType::Bool {
                return Err("La condición ternaria debe ser bool".into());
            }
            let when_true = lower_expression(builder, when_true, values)?;
            let when_false = lower_expression(builder, when_false, values)?;
            if when_true.ty != when_false.ty {
                return Err("Las ramas ternarias deben tener el mismo tipo".into());
            }
            let condition_bit = builder.ins().icmp_imm_u(IntCC::NotEqual, condition.value, 0);
            let value = builder.ins().select(condition_bit, when_true.value, when_false.value);
            Ok(TypedValue { value, ty: when_true.ty })
        }
        _ => Err(format!(
            "Expresión HIR no soportada por el lowering tipado Cranelift: {:?}",
            expression.kind
        )),
    }
}

/// Emit an object exporting `hl_entry() -> f64` from a typed HIR expression.
/// The root expression must be Number; Bool is supported in conditions and
/// intermediate expressions. This remains separate from the product backend.
pub fn emit_typed_expression_object(
    expression: &crate::hir::Expression,
    output: &Path,
) -> Result<(), String> {
    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
    let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(isa, b"hacklang-typed-hir", default_libcall_names())
        .map_err(|error| error.to_string())?;
    let mut module = ObjectModule::new(object_builder);

    let mut signature = module.make_signature();
    signature.returns.push(AbiParam::new(types::F64));
    let function_id = module.declare_function("hl_entry", Linkage::Export, &signature)
        .map_err(|error| error.to_string())?;
    let frontend_config = module.target_config();
    let mut context = module.make_context();
    context.func.signature = signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        let result = lower_expression(&mut builder, expression, &Values::new())?;
        if result.ty != ValueType::Number {
            return Err("La expresión raíz del objeto debe producir number".into());
        }
        builder.ins().return_(&[result.value]);
        builder.finalize(frontend_config);
    }
    module.define_function(function_id, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let object = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, object)
        .map_err(|error| format!("No se pudo escribir el objeto Cranelift: {error}"))
}

#[cfg(test)]
mod tests {
    use super::emit_typed_expression_object;
    use crate::hir::{BinaryOp, ExprId, ExprKind, Expression};

    fn number(id: u32, value: f64) -> Expression {
        Expression { id: ExprId(id), kind: ExprKind::Number(value) }
    }

    fn boolean(id: u32, value: bool) -> Expression {
        Expression { id: ExprId(id), kind: ExprKind::Bool(value) }
    }

    fn binary(id: u32, op: BinaryOp, left: Expression, right: Expression) -> Expression {
        Expression {
            id: ExprId(id),
            kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) },
        }
    }

    #[test]
    fn lowers_boolean_comparison_and_ternary_to_object() {
        let condition = binary(2, BinaryOp::Less, number(0, 3.0), number(1, 4.0));
        let expression = Expression {
            id: ExprId(5),
            kind: ExprKind::Ternary {
                condition: Box::new(condition),
                when_true: Box::new(number(3, 11.0)),
                when_false: Box::new(number(4, 22.0)),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-typed-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_typed_expression_object(&expression, &path).expect("lower typed HIR expression");
        let bytes = std::fs::read(&path).expect("read typed object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove typed object");
    }

    #[test]
    fn rejects_non_boolean_ternary_condition() {
        let expression = Expression {
            id: ExprId(3),
            kind: ExprKind::Ternary {
                condition: Box::new(number(0, 1.0)),
                when_true: Box::new(number(1, 11.0)),
                when_false: Box::new(number(2, 22.0)),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-typed-invalid-{}.o", std::process::id()
        ));
        assert!(emit_typed_expression_object(&expression, &path)
            .expect_err("numeric condition must fail")
            .contains("debe ser bool"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_mismatched_ternary_branches() {
        let expression = Expression {
            id: ExprId(3),
            kind: ExprKind::Ternary {
                condition: Box::new(boolean(0, true)),
                when_true: Box::new(number(1, 11.0)),
                when_false: Box::new(boolean(2, false)),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-typed-mismatch-{}.o", std::process::id()
        ));
        assert!(emit_typed_expression_object(&expression, &path)
            .expect_err("mismatched branches must fail")
            .contains("mismo tipo"));
        let _ = std::fs::remove_file(path);
    }
}
