//! Statement-level typed lowering for the isolated Cranelift backend.
//! Supports numeric/bool values and if/else with explicit SSA block parameters.
//! It is deliberately not wired into hl build. Loops and branch returns are not yet supported.

use std::{collections::HashMap, path::Path};

use cranelift_codegen::ir::{condcodes::{FloatCC, IntCC}, types, AbiParam, BlockArg, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueType { Number, Bool }

#[derive(Clone, Copy)]
struct TypedValue {
    value: cranelift_codegen::ir::Value,
    ty: ValueType,
}

type Values = HashMap<crate::hir::BindingId, TypedValue>;

fn lower_expression(
    builder: &mut FunctionBuilder<'_>,
    expression: &crate::hir::Expression,
    values: &Values,
) -> Result<TypedValue, String> {
    use crate::hir::{BinaryOp, ExprKind};
    match &expression.kind {
        ExprKind::Number(value) if value.is_finite() =>
            Ok(TypedValue { value: builder.ins().f64const(*value), ty: ValueType::Number }),
        ExprKind::Number(_) => Err("NaN e infinito no backend Cranelift aún no están soportados".into()),
        ExprKind::Bool(value) => {
            let zero64 = builder.ins().iconst(types::I64, 0);
            let condition = builder.ins().icmp_imm(
                if *value { IntCC::Equal } else { IntCC::NotEqual }, zero64, 0,
            );
            let one = builder.ins().iconst(types::I8, 1);
            let zero8 = builder.ins().iconst(types::I8, 0);
            let value = builder.ins().select(condition, one, zero8);
            Ok(TypedValue { value, ty: ValueType::Bool })
        }
        ExprKind::Read(binding) => values.get(binding).copied()
            .ok_or_else(|| format!("Binding Cranelift {:?} no inicializado", binding)),
        ExprKind::Binary { op, left, right } => {
            let left = lower_expression(builder, left, values)?;
            let right = lower_expression(builder, right, values)?;
            if left.ty != ValueType::Number || right.ty != ValueType::Number {
                return Err("Las operaciones binarias de esta fase requieren operandos number".into());
            }
            match op {
                BinaryOp::Add => Ok(TypedValue { value: builder.ins().fadd(left.value, right.value), ty: ValueType::Number }),
                BinaryOp::Sub => Ok(TypedValue { value: builder.ins().fsub(left.value, right.value), ty: ValueType::Number }),
                BinaryOp::Mul => Ok(TypedValue { value: builder.ins().fmul(left.value, right.value), ty: ValueType::Number }),
                BinaryOp::Div => Ok(TypedValue { value: builder.ins().fdiv(left.value, right.value), ty: ValueType::Number }),
                BinaryOp::Less | BinaryOp::Greater | BinaryOp::Equal | BinaryOp::NotEqual => {
                    let cc = match op {
                        BinaryOp::Less => FloatCC::LessThan,
                        BinaryOp::Greater => FloatCC::GreaterThan,
                        BinaryOp::Equal => FloatCC::Equal,
                        BinaryOp::NotEqual => FloatCC::NotEqual,
                        _ => unreachable!(),
                    };
                    let condition = builder.ins().fcmp(cc, left.value, right.value);
                    let one = builder.ins().iconst(types::I8, 1);
                    let zero = builder.ins().iconst(types::I8, 0);
                    let value = builder.ins().select(condition, one, zero);
                    Ok(TypedValue { value, ty: ValueType::Bool })
                }
            }
        }
        _ => Err(format!("Expresión HIR no soportada por el lowering de control Cranelift: {:?}", expression.kind)),
    }
}

fn lower_statements(
    builder: &mut FunctionBuilder<'_>,
    statements: &[crate::hir::Statement],
    values: &mut Values,
) -> Result<(), String> {
    use crate::hir::StmtKind;
    for statement in statements {
        match &statement.kind {
            StmtKind::Let { binding, value } => {
                let value = lower_expression(builder, value, values)?;
                values.insert(*binding, value);
            }
            StmtKind::Assign { binding, value } => {
                let previous = values.get(binding)
                    .ok_or_else(|| format!("Asignación a binding {:?} no inicializado", binding))?;
                let value = lower_expression(builder, value, values)?;
                if value.ty != previous.ty {
                    return Err(format!("Cambio de tipo no permitido en binding {:?}", binding));
                }
                values.insert(*binding, value);
            }
            StmtKind::Block { statements, .. } => {
                let visible: std::collections::HashSet<_> = values.keys().copied().collect();
                lower_statements(builder, statements, values)?;
                values.retain(|binding, _| visible.contains(binding));
            }
            StmtKind::If { condition, then_body, else_body, .. } => {
                let condition = lower_expression(builder, condition, values)?;
                if condition.ty != ValueType::Bool {
                    return Err("La condición de if debe ser bool".into());
                }

                let mut visible: Vec<_> = values.keys().copied().collect();
                visible.sort_unstable();
                let then_block = builder.create_block();
                let else_block = builder.create_block();
                let merge_block = builder.create_block();
                let merge_params: Vec<_> = visible.iter().map(|binding| {
                    let ty = match values[binding].ty {
                        ValueType::Number => types::F64,
                        ValueType::Bool => types::I8,
                    };
                    (*binding, builder.append_block_param(merge_block, ty))
                }).collect();
                let condition_bit = builder.ins().icmp_imm(IntCC::NotEqual, condition.value, 0);
                builder.ins().brif(condition_bit, then_block, &[], else_block, &[]);

                builder.switch_to_block(then_block);
                builder.seal_block(then_block);
                let mut then_values = values.clone();
                lower_statements(builder, then_body, &mut then_values)?;
                let then_args: Vec<_> = visible.iter().map(|binding| {
                    BlockArg::Value(then_values.get(binding).expect("visible binding retained").value)
                }).collect();
                builder.ins().jump(merge_block, &then_args);

                builder.switch_to_block(else_block);
                builder.seal_block(else_block);
                let mut else_values = values.clone();
                lower_statements(builder, else_body, &mut else_values)?;
                let else_args: Vec<_> = visible.iter().map(|binding| {
                    BlockArg::Value(else_values.get(binding).expect("visible binding retained").value)
                }).collect();
                builder.ins().jump(merge_block, &else_args);

                builder.switch_to_block(merge_block);
                builder.seal_block(merge_block);
                for (binding, parameter) in merge_params {
                    let ty = values[&binding].ty;
                    values.insert(binding, TypedValue { value: parameter, ty });
                }
            }
            other => return Err(format!("Sentencia HIR no soportada por el lowering de control Cranelift: {:?}", other)),
        }
    }
    Ok(())
}

/// Emit an object exporting hl_entry() -> f64 from HIR statements.
/// Supports let/assign/block/if-else and a final numeric return.
pub fn emit_if_else_object(statements: &[crate::hir::Statement], output: &Path) -> Result<(), String> {
    use crate::hir::StmtKind;

    let mut flags_builder = settings::builder();
    flags_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flags_builder);
    let isa = cranelift_native::builder().map_err(|error| error.to_string())?
        .finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(isa, b"hacklang-if-else", default_libcall_names())
        .map_err(|error| error.to_string())?;
    let mut module = ObjectModule::new(object_builder);
    let mut signature = module.make_signature();
    signature.returns.push(AbiParam::new(types::F64));
    let function = module.declare_function("hl_entry", Linkage::Export, &signature)
        .map_err(|error| error.to_string())?;
    let target = module.target_config();
    let mut context = module.make_context();
    context.func.signature = signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        let mut values = Values::new();
        let mut return_value = None;
        for (index, statement) in statements.iter().enumerate() {
            if let StmtKind::Return(expression) = &statement.kind {
                if index + 1 != statements.len() {
                    return Err("return debe ser la última sentencia del subconjunto Cranelift".into());
                }
                let value = lower_expression(&mut builder, expression, &values)?;
                if value.ty != ValueType::Number {
                    return Err("El retorno del objeto Cranelift debe ser number".into());
                }
                return_value = Some(value.value);
                break;
            }
            lower_statements(&mut builder, std::slice::from_ref(statement), &mut values)?;
        }
        let result = return_value.unwrap_or_else(|| builder.ins().f64const(0.0));
        builder.ins().return_(&[result]);
        builder.finalize(target);
    }
    module.define_function(function, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let bytes = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, bytes).map_err(|error| format!("No se pudo escribir el objeto Cranelift: {error}"))
}

#[cfg(test)]
mod tests {
    use super::emit_if_else_object;
    use crate::hir::{BindingId, BinaryOp, ExprId, ExprKind, Expression, Statement, StmtId, StmtKind};

    fn number(id: u32, n: f64) -> Expression { Expression { id: ExprId(id), kind: ExprKind::Number(n) } }
    fn read(id: u32, binding: u32) -> Expression { Expression { id: ExprId(id), kind: ExprKind::Read(BindingId(binding)) } }
    fn binary(id: u32, op: BinaryOp, left: Expression, right: Expression) -> Expression {
        Expression { id: ExprId(id), kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) } }
    }

    #[test]
    fn lowers_if_else_with_ssa_binding_merge_to_elf_object() {
        let statements = vec![
            Statement { id: StmtId(0), kind: StmtKind::Let { binding: BindingId(0), value: number(0, 1.0) } },
            Statement { id: StmtId(1), kind: StmtKind::If {
                condition: binary(3, BinaryOp::Less, number(1, 2.0), number(2, 3.0)),
                then_scope: crate::hir::ScopeId(1),
                then_body: vec![Statement { id: StmtId(2), kind: StmtKind::Assign { binding: BindingId(0), value: number(4, 10.0) } }],
                else_scope: Some(crate::hir::ScopeId(2)),
                else_body: vec![Statement { id: StmtId(3), kind: StmtKind::Assign { binding: BindingId(0), value: number(5, 20.0) } }],
            }},
            Statement { id: StmtId(4), kind: StmtKind::Return(read(6, 0)) },
        ];
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-if-{}.o", std::process::id()));
        let _ = std::fs::remove_file(&path);
        emit_if_else_object(&statements, &path).expect("lower if/else with SSA merge");
        let bytes = std::fs::read(&path).expect("read generated object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove generated object");
    }

    #[test]
    fn rejects_non_boolean_if_condition() {
        let statements = vec![Statement { id: StmtId(0), kind: StmtKind::If {
            condition: number(0, 1.0), then_scope: crate::hir::ScopeId(1),
            then_body: vec![], else_scope: None, else_body: vec![],
        }}];
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-if-invalid-{}.o", std::process::id()));
        assert!(emit_if_else_object(&statements, &path).expect_err("if condition must be bool").contains("debe ser bool"));
        let _ = std::fs::remove_file(path);
    }
}
