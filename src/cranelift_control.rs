//! Isolated typed HIR -> Cranelift lowering for numeric/bool control flow.
//! Emits an ELF object exporting hl_entry() -> f64. Not connected to hl build.

use std::{collections::HashMap, path::Path};

use cranelift_codegen::ir::{
    condcodes::{FloatCC, IntCC}, types, AbiParam, Block, BlockArg, InstBuilder,
};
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

#[derive(Clone)]
struct LoopBlocks {
    header: Block,
    exit: Block,
    carried: Vec<crate::hir::BindingId>,
}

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
            let value = builder.ins().iconst(types::I8, i64::from(*value));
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
        _ => Err(format!("Expresión HIR no soportada por Cranelift: {:?}", expression.kind)),
    }
}

fn block_arguments(values: &Values, bindings: &[crate::hir::BindingId]) -> Result<Vec<BlockArg>, String> {
    bindings.iter().map(|binding| {
        values.get(binding)
            .map(|value| BlockArg::Value(value.value))
            .ok_or_else(|| format!("Binding de control {:?} no disponible", binding))
    }).collect()
}

fn lower_statements(
    builder: &mut FunctionBuilder<'_>,
    statements: &[crate::hir::Statement],
    values: &mut Values,
    loops: &mut Vec<LoopBlocks>,
) -> Result<bool, String> {
    use crate::hir::StmtKind;
    let mut reachable = true;
    for statement in statements {
        if !reachable { break; }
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
                reachable = lower_statements(builder, statements, values, loops)?;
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
                let condition_bit = builder.ins().icmp_imm_u(IntCC::NotEqual, condition.value, 0);
                builder.ins().brif(condition_bit, then_block, &[], else_block, &[]);

                builder.switch_to_block(then_block);
                builder.seal_block(then_block);
                let mut then_values = values.clone();
                let then_reachable = lower_statements(builder, then_body, &mut then_values, loops)?;
                if then_reachable {
                    let args = block_arguments(&then_values, &visible)?;
                    builder.ins().jump(merge_block, &args);
                }

                builder.switch_to_block(else_block);
                builder.seal_block(else_block);
                let mut else_values = values.clone();
                let else_reachable = lower_statements(builder, else_body, &mut else_values, loops)?;
                if else_reachable {
                    let args = block_arguments(&else_values, &visible)?;
                    builder.ins().jump(merge_block, &args);
                }

                builder.switch_to_block(merge_block);
                builder.seal_block(merge_block);
                if !then_reachable && !else_reachable {
                    // This block has no incoming edge; terminate it so the IR
                    // remains valid while preserving the unreachable flow state.
                    let zero = builder.ins().f64const(0.0);
                    builder.ins().return_(&[zero]);
                    reachable = false;
                } else {
                    let incoming = if then_reachable { &then_values } else { &else_values };
                    for (binding, parameter) in merge_params {
                        let ty = incoming[&binding].ty;
                        values.insert(binding, TypedValue { value: parameter, ty });
                    }
                }
            }
            StmtKind::While { condition, body, .. } => {
                let mut carried: Vec<_> = values.keys().copied().collect();
                carried.sort_unstable();
                let header = builder.create_block();
                let body_block = builder.create_block();
                let exit = builder.create_block();

                let header_params: Vec<_> = carried.iter().map(|binding| {
                    let ty = match values[binding].ty {
                        ValueType::Number => types::F64,
                        ValueType::Bool => types::I8,
                    };
                    (*binding, builder.append_block_param(header, ty))
                }).collect();
                let exit_params: Vec<_> = carried.iter().map(|binding| {
                    let ty = match values[binding].ty {
                        ValueType::Number => types::F64,
                        ValueType::Bool => types::I8,
                    };
                    (*binding, builder.append_block_param(exit, ty))
                }).collect();

                let initial_args = block_arguments(values, &carried)?;
                builder.ins().jump(header, &initial_args);
                builder.switch_to_block(header);
                let mut header_values = values.clone();
                for (binding, parameter) in &header_params {
                    let ty = header_values[binding].ty;
                    header_values.insert(*binding, TypedValue { value: *parameter, ty });
                }
                let test = lower_expression(builder, condition, &header_values)?;
                if test.ty != ValueType::Bool {
                    return Err("La condición de while debe ser bool".into());
                }
                let condition_bit = builder.ins().icmp_imm_u(IntCC::NotEqual, test.value, 0);
                let exit_args = block_arguments(&header_values, &carried)?;
                builder.ins().brif(condition_bit, body_block, &[], exit, &exit_args);

                builder.switch_to_block(body_block);
                builder.seal_block(body_block);
                loops.push(LoopBlocks { header, exit, carried: carried.clone() });
                let mut body_values = header_values.clone();
                let body_reachable = lower_statements(builder, body, &mut body_values, loops)?;
                loops.pop();
                if body_reachable {
                    let backedge_args = block_arguments(&body_values, &carried)?;
                    builder.ins().jump(header, &backedge_args);
                }

                builder.seal_block(header);
                builder.seal_block(exit);
                builder.switch_to_block(exit);
                for (binding, parameter) in exit_params {
                    let ty = values[&binding].ty;
                    values.insert(binding, TypedValue { value: parameter, ty });
                }
                // Locals introduced inside the loop are not visible after it.
            }
            StmtKind::Break => {
                let context = loops.last().cloned()
                    .ok_or_else(|| "break fuera de un bucle en lowering Cranelift".to_string())?;
                let args = block_arguments(values, &context.carried)?;
                builder.ins().jump(context.exit, &args);
                reachable = false;
            }
            StmtKind::Continue => {
                let context = loops.last().cloned()
                    .ok_or_else(|| "continue fuera de un bucle en lowering Cranelift".to_string())?;
                let args = block_arguments(values, &context.carried)?;
                builder.ins().jump(context.header, &args);
                reachable = false;
            }
            StmtKind::Return(expression) => {
                let value = lower_expression(builder, expression, values)?;
                if value.ty != ValueType::Number {
                    return Err("El retorno del objeto Cranelift debe ser number".into());
                }
                builder.ins().return_(&[value.value]);
                reachable = false;
            }
            other => return Err(format!("Sentencia HIR no soportada por Cranelift: {:?}", other)),
        }
    }
    Ok(reachable)
}

/// Emit an object exporting hl_entry() -> f64 from an existing HIR statement list.
pub fn emit_control_flow_object(statements: &[crate::hir::Statement], output: &Path) -> Result<(), String> {
    let mut flags_builder = settings::builder();
    flags_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flags_builder);
    let isa = cranelift_native::builder().map_err(|error| error.to_string())?
        .finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(isa, b"hacklang-control-flow", default_libcall_names())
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
        let mut loops = Vec::new();
        let reachable = lower_statements(&mut builder, statements, &mut values, &mut loops)?;
        if reachable {
            let zero = builder.ins().f64const(0.0);
            builder.ins().return_(&[zero]);
        }
        builder.finalize(target);
    }
    module.define_function(function, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let bytes = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, bytes).map_err(|error| format!("No se pudo escribir el objeto Cranelift: {error}"))
}

#[cfg(test)]
mod tests {
    use super::emit_control_flow_object;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT_TEST_FILE: AtomicUsize = AtomicUsize::new(0);
    use crate::hir::{BindingId, BinaryOp, ExprId, ExprKind, Expression, ScopeId, Statement, StmtId, StmtKind};

    fn number(id: u32, n: f64) -> Expression { Expression { id: ExprId(id), kind: ExprKind::Number(n) } }
    fn read(id: u32, binding: u32) -> Expression { Expression { id: ExprId(id), kind: ExprKind::Read(BindingId(binding)) } }
    fn binary(id: u32, op: BinaryOp, left: Expression, right: Expression) -> Expression {
        Expression { id: ExprId(id), kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) } }
    }
    fn statement(id: u32, kind: StmtKind) -> Statement { Statement { id: StmtId(id), kind } }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn run_native(statements: &[Statement]) -> f64 {
        use std::{ffi::{c_void, CString}, os::raw::c_char, process::Command};

        #[link(name = "dl")]
        unsafe extern "C" {
            fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> i32;
        }

        let sequence = NEXT_TEST_FILE.fetch_add(1, Ordering::Relaxed);
        let stem = format!("hacklang-cranelift-control-{}-{sequence}", std::process::id());
        let object = std::env::temp_dir().join(format!("{stem}.o"));
        let shared = std::env::temp_dir().join(format!("{stem}.so"));
        let _ = std::fs::remove_file(&object);
        let _ = std::fs::remove_file(&shared);
        emit_control_flow_object(statements, &object).expect("emit control-flow object");
        let bytes = std::fs::read(&object).expect("read generated object");
        assert!(bytes.starts_with(b"\x7fELF"), "expected ELF object");
        let link = Command::new("ld").arg("-shared").arg("-o").arg(&shared).arg(&object)
            .output().expect("run system linker");
        assert!(link.status.success(), "ld failed: {}", String::from_utf8_lossy(&link.stderr));
        let path = CString::new(shared.to_string_lossy().as_bytes()).expect("valid path");
        let symbol = CString::new("hl_entry").expect("valid symbol");
        let handle = unsafe { dlopen(path.as_ptr(), 2) };
        assert!(!handle.is_null(), "dlopen failed");
        let address = unsafe { dlsym(handle, symbol.as_ptr()) };
        assert!(!address.is_null(), "hl_entry symbol missing");
        let entry: unsafe extern "C" fn() -> f64 = unsafe { std::mem::transmute(address) };
        let result = unsafe { entry() };
        assert_eq!(unsafe { dlclose(handle) }, 0);
        std::fs::remove_file(object).expect("remove object");
        std::fs::remove_file(shared).expect("remove shared object");
        result
    }

    #[test]
    fn lowers_if_else_and_executes_selected_branch_natively() {
        let statements = vec![
            statement(0, StmtKind::Let { binding: BindingId(0), value: number(0, 1.0) }),
            statement(1, StmtKind::If {
                condition: binary(3, BinaryOp::Less, number(1, 2.0), number(2, 3.0)),
                then_scope: ScopeId(1),
                then_body: vec![statement(2, StmtKind::Assign { binding: BindingId(0), value: number(4, 10.0) })],
                else_scope: Some(ScopeId(2)),
                else_body: vec![statement(3, StmtKind::Assign { binding: BindingId(0), value: number(5, 20.0) })],
            }),
            statement(4, StmtKind::Return(read(6, 0))),
        ];
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&statements), 10.0);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-if-portable.o");
            emit_control_flow_object(&statements, &path).expect("emit if/else object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn lowers_while_break_continue_and_nested_if_natively() {
        let add = |id, left, right| binary(id, BinaryOp::Add, left, right);
        let less = |id, left, right| binary(id, BinaryOp::Less, left, right);
        let equal = |id, left, right| binary(id, BinaryOp::Equal, left, right);
        let statements = vec![
            statement(0, StmtKind::Let { binding: BindingId(0), value: number(0, 0.0) }), // i
            statement(1, StmtKind::Let { binding: BindingId(1), value: number(1, 0.0) }), // sum
            statement(2, StmtKind::While {
                scope: ScopeId(1),
                condition: less(4, read(2, 0), number(3, 10.0)),
                body: vec![
                    statement(3, StmtKind::Assign { binding: BindingId(0), value: add(5, read(5, 0), number(6, 1.0)) }),
                    statement(4, StmtKind::If {
                        condition: equal(9, read(7, 0), number(8, 3.0)),
                        then_scope: ScopeId(2),
                        then_body: vec![statement(5, StmtKind::Continue)],
                        else_scope: Some(ScopeId(3)),
                        else_body: vec![],
                    }),
                    statement(6, StmtKind::If {
                        condition: equal(12, read(10, 0), number(11, 7.0)),
                        then_scope: ScopeId(4),
                        then_body: vec![statement(7, StmtKind::Break)],
                        else_scope: Some(ScopeId(5)),
                        else_body: vec![],
                    }),
                    statement(8, StmtKind::Assign { binding: BindingId(1), value: add(15, read(13, 1), read(14, 0)) }),
                ],
            }),
            statement(9, StmtKind::Return(read(16, 1))),
        ];
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&statements), 18.0);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-loop-portable.o");
            emit_control_flow_object(&statements, &path).expect("emit loop object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn lowers_if_without_else_and_returns_from_branches() {
        let no_else = vec![
            statement(0, StmtKind::If {
                condition: Expression { id: ExprId(0), kind: ExprKind::Bool(true) },
                then_scope: ScopeId(1),
                then_body: vec![statement(1, StmtKind::Return(number(1, 41.0)))],
                else_scope: None,
                else_body: vec![],
            }),
            statement(2, StmtKind::Return(number(2, 99.0))),
        ];
        let both_return = vec![
            statement(0, StmtKind::If {
                condition: binary(2, BinaryOp::Greater, number(0, 2.0), number(1, 1.0)),
                then_scope: ScopeId(1),
                then_body: vec![statement(3, StmtKind::Return(number(3, 3.0)))],
                else_scope: Some(ScopeId(2)),
                else_body: vec![statement(4, StmtKind::Return(number(4, 4.0)))],
            }),
        ];
        let not_equal = vec![
            statement(0, StmtKind::If {
                condition: binary(2, BinaryOp::NotEqual, number(0, 1.0), number(1, 1.0)),
                then_scope: ScopeId(1),
                then_body: vec![statement(3, StmtKind::Return(number(3, 5.0)))],
                else_scope: Some(ScopeId(2)),
                else_body: vec![statement(4, StmtKind::Return(number(4, 6.0)))],
            }),
        ];
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert_eq!(run_native(&no_else), 41.0);
            assert_eq!(run_native(&both_return), 3.0);
            assert_eq!(run_native(&not_equal), 6.0);
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            for (index, program) in [&no_else, &both_return, &not_equal].iter().enumerate() {
                let path = std::env::temp_dir().join(format!("hacklang-cranelift-branch-portable-{index}.o"));
                emit_control_flow_object(program, &path).expect("emit branch object");
                assert!(!std::fs::read(&path).expect("read object").is_empty());
                let _ = std::fs::remove_file(path);
            }
        }
    }

    #[test]
    fn carries_boolean_bindings_through_if_and_while_ssa_merges() {
        let statements = vec![
            statement(0, StmtKind::Let {
                binding: BindingId(0),
                value: Expression { id: ExprId(0), kind: ExprKind::Bool(true) },
            }),
            statement(1, StmtKind::Let {
                binding: BindingId(1),
                value: number(1, 0.0),
            }),
            statement(2, StmtKind::While {
                scope: ScopeId(1),
                condition: binary(4, BinaryOp::Less, read(2, 1), number(3, 2.0)),
                body: vec![
                    statement(3, StmtKind::If {
                        condition: binary(7, BinaryOp::Equal, read(5, 1), number(6, 0.0)),
                        then_scope: ScopeId(2),
                        then_body: vec![statement(4, StmtKind::Assign {
                            binding: BindingId(0),
                            value: Expression { id: ExprId(8), kind: ExprKind::Bool(false) },
                        })],
                        else_scope: Some(ScopeId(3)),
                        else_body: vec![statement(5, StmtKind::Assign {
                            binding: BindingId(0),
                            value: Expression { id: ExprId(9), kind: ExprKind::Bool(true) },
                        })],
                    }),
                    statement(6, StmtKind::Assign {
                        binding: BindingId(1),
                        value: binary(12, BinaryOp::Add, read(10, 1), number(11, 1.0)),
                    }),
                ],
            }),
            statement(7, StmtKind::If {
                condition: read(13, 0),
                then_scope: ScopeId(4),
                then_body: vec![statement(8, StmtKind::Return(number(14, 1.0)))],
                else_scope: Some(ScopeId(5)),
                else_body: vec![statement(9, StmtKind::Return(number(15, 0.0)))],
            }),
        ];

        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&statements), 1.0);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-bool-ssa-portable.o");
            emit_control_flow_object(&statements, &path).expect("emit boolean SSA object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn lowers_typed_ternary_expression_and_rejects_invalid_types() {
        let ternary = Expression {
            id: ExprId(3),
            kind: ExprKind::Ternary {
                condition: Box::new(Expression { id: ExprId(0), kind: ExprKind::Bool(true) }),
                when_true: Box::new(number(1, 17.0)),
                when_false: Box::new(number(2, 29.0)),
            },
        };
        let program = vec![statement(0, StmtKind::Return(ternary))];
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&program), 17.0);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-ternary-portable.o");
            emit_control_flow_object(&program, &path).expect("emit ternary object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }

        let bad_condition = vec![statement(0, StmtKind::Return(Expression {
            id: ExprId(3),
            kind: ExprKind::Ternary {
                condition: Box::new(number(0, 1.0)),
                when_true: Box::new(number(1, 17.0)),
                when_false: Box::new(number(2, 29.0)),
            },
        }))];
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-ternary-invalid-{}.o", std::process::id()));
        assert!(emit_control_flow_object(&bad_condition, &path)
            .expect_err("numeric ternary condition must fail").contains("debe ser bool"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn lowers_all_numeric_arithmetic_operators() {
        let expression = binary(
            5, BinaryOp::Div,
            binary(3, BinaryOp::Mul,
                binary(2, BinaryOp::Sub, number(0, 20.0), number(1, 5.0)),
                number(4, 2.0)),
            number(6, 3.0),
        );
        let program = vec![statement(0, StmtKind::Return(expression))];
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&program), 10.0);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-arithmetic-portable.o");
            emit_control_flow_object(&program, &path).expect("emit arithmetic object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn matches_interpreter_for_ast_lowered_loop_with_break_and_continue() {
        use crate::ast::{
            AssignStatement, Expression as AstExpr, IfStatement, LetStatement,
            Program as AstProgram, Statement as AstStmt, WhileStatement,
        };
        use crate::evaluador::{Evaluator, Value};
        use crate::lexer::Token;

        let number = |value| AstExpr::NumberLiteral(value);
        let ident = |name: &str| AstExpr::Identifier(name.to_string());
        let binary = |left, operator, right| AstExpr::Infix {
            left: Box::new(left),
            operator,
            right: Box::new(right),
        };
        let program = AstProgram { statements: vec![
            AstStmt::Let(LetStatement { name: "i".into(), value: number(0.0) }),
            AstStmt::Let(LetStatement { name: "sum".into(), value: number(0.0) }),
            AstStmt::While(WhileStatement {
                condition: binary(ident("i"), Token::Less, number(10.0)),
                body: vec![
                    AstStmt::Assign(AssignStatement {
                        name: "i".into(),
                        value: binary(ident("i"), Token::Plus, number(1.0)),
                    }),
                    AstStmt::If(IfStatement {
                        condition: binary(ident("i"), Token::Tilde, number(3.0)),
                        true_body: vec![AstStmt::Continue],
                        false_body: None,
                    }),
                    AstStmt::If(IfStatement {
                        condition: binary(ident("i"), Token::Tilde, number(7.0)),
                        true_body: vec![AstStmt::Break],
                        false_body: None,
                    }),
                    AstStmt::Assign(AssignStatement {
                        name: "sum".into(),
                        value: binary(ident("sum"), Token::Plus, ident("i")),
                    }),
                ],
            }),
        ]};

        let mut interpreter = Evaluator::new();
        interpreter.evaluate(&program).expect("interpreter evaluates AST");
        let expected = match interpreter.get_var("sum") {
            Some(Value::Number(value)) => *value,
            other => panic!("interpreter produced unexpected sum: {other:?}"),
        };

        let mut hir = crate::hir::lower(&program).expect("lower same AST to HIR");
        let sum_binding = hir.bindings.iter()
            .find(|binding| binding.name == "sum")
            .expect("sum binding in HIR")
            .id;
        hir.statements.push(statement(10_000, StmtKind::Return(Expression {
            id: ExprId(10_000),
            kind: ExprKind::Read(sum_binding),
        })));

        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&hir.statements), expected);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-differential-portable.o");
            emit_control_flow_object(&hir.statements, &path).expect("emit differential object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn matches_interpreter_for_boolean_bindings_carried_through_loop_and_if() {
        use crate::ast::{
            AssignStatement, Expression as AstExpr, IfStatement, LetStatement,
            Program as AstProgram, Statement as AstStmt, WhileStatement,
        };
        use crate::evaluador::{Evaluator, Value};
        use crate::lexer::Token;

        let number = |value| AstExpr::NumberLiteral(value);
        let ident = |name: &str| AstExpr::Identifier(name.to_string());
        let binary = |left, operator, right| AstExpr::Infix {
            left: Box::new(left),
            operator,
            right: Box::new(right),
        };
        let program = AstProgram { statements: vec![
            AstStmt::Let(LetStatement { name: "flag".into(), value: AstExpr::BoolLiteral(true) }),
            AstStmt::Let(LetStatement { name: "i".into(), value: number(0.0) }),
            AstStmt::Let(LetStatement { name: "result".into(), value: number(0.0) }),
            AstStmt::While(WhileStatement {
                condition: binary(ident("i"), Token::Less, number(2.0)),
                body: vec![
                    AstStmt::If(IfStatement {
                        condition: binary(ident("i"), Token::Tilde, number(0.0)),
                        true_body: vec![AstStmt::Assign(AssignStatement {
                            name: "flag".into(), value: AstExpr::BoolLiteral(false),
                        })],
                        false_body: Some(vec![AstStmt::Assign(AssignStatement {
                            name: "flag".into(), value: AstExpr::BoolLiteral(true),
                        })]),
                    }),
                    AstStmt::Assign(AssignStatement {
                        name: "i".into(),
                        value: binary(ident("i"), Token::Plus, number(1.0)),
                    }),
                ],
            }),
            AstStmt::If(IfStatement {
                condition: ident("flag"),
                true_body: vec![AstStmt::Assign(AssignStatement {
                    name: "result".into(), value: number(1.0),
                })],
                false_body: Some(vec![AstStmt::Assign(AssignStatement {
                    name: "result".into(), value: number(0.0),
                })]),
            }),
        ]};

        let mut interpreter = Evaluator::new();
        interpreter.evaluate(&program).expect("interpreter evaluates AST");
        let expected = match interpreter.get_var("result") {
            Some(Value::Number(value)) => *value,
            other => panic!("interpreter produced unexpected result: {other:?}"),
        };

        let mut hir = crate::hir::lower(&program).expect("lower same AST to HIR");
        let result_binding = hir.bindings.iter()
            .find(|binding| binding.name == "result")
            .expect("result binding in HIR")
            .id;
        hir.statements.push(statement(20_000, StmtKind::Return(Expression {
            id: ExprId(20_000),
            kind: ExprKind::Read(result_binding),
        })));

        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(run_native(&hir.statements), expected);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let path = std::env::temp_dir().join("hacklang-cranelift-bool-differential-portable.o");
            emit_control_flow_object(&hir.statements, &path).expect("emit boolean differential object");
            assert!(!std::fs::read(&path).expect("read object").is_empty());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn rejects_non_boolean_if_and_while_conditions() {
        let bad_if = vec![statement(0, StmtKind::If {
            condition: number(0, 1.0), then_scope: ScopeId(1), then_body: vec![],
            else_scope: None, else_body: vec![],
        })];
        let bad_while = vec![statement(0, StmtKind::While {
            scope: ScopeId(1), condition: number(0, 1.0), body: vec![],
        })];
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-invalid-{}.o", std::process::id()));
        assert!(emit_control_flow_object(&bad_if, &path).expect_err("if requires bool").contains("if debe ser bool"));
        assert!(emit_control_flow_object(&bad_while, &path).expect_err("while requires bool").contains("while debe ser bool"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_break_and_continue_outside_loops() {
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-outside-loop-{}.o", std::process::id()));
        assert!(emit_control_flow_object(&[statement(0, StmtKind::Break)], &path).is_err());
        assert!(emit_control_flow_object(&[statement(0, StmtKind::Continue)], &path).is_err());
        let _ = std::fs::remove_file(path);
    }
}
