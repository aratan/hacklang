//! Isolated typed HIR -> Cranelift lowering for numeric/bool control flow.
//! Emits an ELF object exporting hl_entry() -> f64. Not connected to hl build.

use std::path::Path;

use crate::cranelift_typed::{lower_expression, TypedValue, ValueType, Values};

use cranelift_codegen::ir::{
    condcodes::IntCC, types, AbiParam, Block, BlockArg, InstBuilder,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

#[derive(Clone)]
pub(crate) struct LoopBlocks {
    header: Block,
    exit: Block,
    carried: Vec<crate::hir::BindingId>,
}

fn block_arguments(values: &Values, bindings: &[crate::hir::BindingId]) -> Result<Vec<BlockArg>, String> {
    bindings.iter().map(|binding| {
        values.get(binding)
            .map(|value| BlockArg::Value(value.value))
            .ok_or_else(|| format!("Binding de control {:?} no disponible", binding))
    }).collect()
}

pub(crate) fn lower_statements_with(
    builder: &mut FunctionBuilder<'_>,
    statements: &[crate::hir::Statement],
    values: &mut Values,
    loops: &mut Vec<LoopBlocks>,
    lower_expr: &mut dyn FnMut(&mut FunctionBuilder<'_>, &crate::hir::Expression, &Values) -> Result<TypedValue, String>,
    write_binding: &mut dyn FnMut(&mut FunctionBuilder<'_>, crate::hir::BindingId, TypedValue, &mut Values) -> Result<(), String>,
    write_index: &mut dyn FnMut(&mut FunctionBuilder<'_>, crate::hir::BindingId, &[crate::hir::Expression], &crate::hir::Expression, &mut Values) -> Result<(), String>,
    return_value: &mut dyn FnMut(&mut FunctionBuilder<'_>, TypedValue) -> Result<(), String>,
    print_value: &mut dyn FnMut(&mut FunctionBuilder<'_>, TypedValue) -> Result<(), String>,
) -> Result<bool, String> {
    use crate::hir::StmtKind;
    let mut reachable = true;
    for statement in statements {
        if !reachable { break; }
        match &statement.kind {
            StmtKind::Let { binding, value } => {
                // Function declarations are resolved statically and emitted separately.
                if matches!(value.kind, crate::hir::ExprKind::Closure(_)) { continue; }
                let lowered = lower_expr(builder, value, values)?;
                write_binding(builder, *binding, lowered, values)?;
            }
            StmtKind::Assign { binding, value } => {
                let lowered = lower_expr(builder, value, values)?;
                write_binding(builder, *binding, lowered, values)?;
            }
            StmtKind::IndexAssign { binding, indices, value } => {
                write_index(builder, *binding, indices, value, values)?;
            }
            StmtKind::Block { statements, .. } => {
                let visible: std::collections::HashSet<_> = values.keys().copied().collect();
                reachable = lower_statements_with(builder, statements, values, loops, lower_expr, write_binding, write_index, return_value, print_value)?;
                values.retain(|binding, _| visible.contains(binding));
            }
            StmtKind::If { condition, then_body, else_body, .. } => {
                let condition = lower_expr(builder, condition, values)?;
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
                        ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => types::I64,
                    };
                    (*binding, builder.append_block_param(merge_block, ty))
                }).collect();
                let condition_bit = builder.ins().icmp_imm_u(IntCC::NotEqual, condition.value, 0);
                builder.ins().brif(condition_bit, then_block, &[], else_block, &[]);

                builder.switch_to_block(then_block);
                builder.seal_block(then_block);
                let mut then_values = values.clone();
                let then_reachable = lower_statements_with(builder, then_body, &mut then_values, loops, lower_expr, write_binding, write_index, return_value, print_value)?;
                if then_reachable {
                    let args = block_arguments(&then_values, &visible)?;
                    builder.ins().jump(merge_block, &args);
                }

                builder.switch_to_block(else_block);
                builder.seal_block(else_block);
                let mut else_values = values.clone();
                let else_reachable = lower_statements_with(builder, else_body, &mut else_values, loops, lower_expr, write_binding, write_index, return_value, print_value)?;
                if else_reachable {
                    let args = block_arguments(&else_values, &visible)?;
                    builder.ins().jump(merge_block, &args);
                }

                builder.switch_to_block(merge_block);
                builder.seal_block(merge_block);
                if !then_reachable && !else_reachable {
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
                        ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => types::I64,
                    };
                    (*binding, builder.append_block_param(header, ty))
                }).collect();
                let exit_params: Vec<_> = carried.iter().map(|binding| {
                    let ty = match values[binding].ty {
                        ValueType::Number => types::F64,
                        ValueType::Bool => types::I8,
                        ValueType::ArrayNumber | ValueType::ArrayBool | ValueType::String | ValueType::MapNumber | ValueType::MapBool | ValueType::MapString => types::I64,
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
                let test = lower_expr(builder, condition, &header_values)?;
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
                let body_reachable = lower_statements_with(builder, body, &mut body_values, loops, lower_expr, write_binding, write_index, return_value, print_value)?;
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
            StmtKind::Print(expression) => {
                let value = lower_expr(builder, expression, values)?;
                print_value(builder, value)?;
            }
            StmtKind::Return(expression) => {
                let value = lower_expr(builder, expression, values)?;
                return_value(builder, value)?;
                reachable = false;
            }
            other => return Err(format!("Sentencia HIR no soportada por Cranelift: {:?}", other)),
        }
    }
    Ok(reachable)
}

fn lower_statements(
    builder: &mut FunctionBuilder<'_>,
    statements: &[crate::hir::Statement],
    values: &mut Values,
    loops: &mut Vec<LoopBlocks>,
) -> Result<bool, String> {
    let mut lower_expr = |builder: &mut FunctionBuilder<'_>, expression: &crate::hir::Expression, values: &Values| {
        lower_expression(builder, expression, values)
    };
    let mut write_binding = |_: &mut FunctionBuilder<'_>, binding: crate::hir::BindingId, value: TypedValue, values: &mut Values| {
        if let Some(previous) = values.get(&binding) {
            if previous.ty != value.ty {
                return Err(format!("Cambio de tipo no permitido en binding {:?}", binding));
            }
        }
        values.insert(binding, value);
        Ok(())
    };
    let mut write_index = |_: &mut FunctionBuilder<'_>, _binding: crate::hir::BindingId, _indices: &[crate::hir::Expression], _value: &crate::hir::Expression, _values: &mut Values| {
        Err("IndexAssign todavía no está disponible en este lowering Cranelift".into())
    };
    let mut return_value = |builder: &mut FunctionBuilder<'_>, value: TypedValue| {
        let result = match value.ty {
            ValueType::Number => value.value,
            ValueType::Bool => {
                let condition = builder.ins().icmp_imm_u(IntCC::NotEqual, value.value, 0);
                let yes = builder.ins().f64const(1.0);
                let no = builder.ins().f64const(0.0);
                builder.ins().select(condition, yes, no)
            }
            _ => return Err("El lowering de control independiente solo admite retornos escalares".into()),
        };
        builder.ins().return_(&[result]);
        Ok(())
    };
    let mut print_value = |_: &mut FunctionBuilder<'_>, _: TypedValue| {
        Err("print requiere el runtime standalone Cranelift".into())
    };
    lower_statements_with(builder, statements, values, loops, &mut lower_expr, &mut write_binding, &mut write_index, &mut return_value, &mut print_value)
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
    #[test]
    fn rejects_print_when_control_wrapper_has_no_runtime_callback() {
        let path = std::env::temp_dir().join(format!("hacklang-cranelift-print-{}.o", std::process::id()));
        let error = emit_control_flow_object(
            &[statement(0, StmtKind::Print(number(0, 1.0)))],
            &path,
        ).expect_err("print must not be silently accepted without a runtime output ABI");
        assert!(error.contains("print requiere el runtime standalone Cranelift"));
        let _ = std::fs::remove_file(path);
    }

}
