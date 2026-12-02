//! Isolated Cranelift lowering for statically resolved numeric/boolean functions.
//!
//! This first function milestone deliberately supports expression-bodied
//! functions with numeric parameters, Number/Bool results, direct calls and
//! recursion. It consumes the existing MemoryPlan activation metadata. It does
//! not materialize closures or captured mutable cells and is not wired to
//! `hl build`.

use std::{collections::{HashMap, HashSet}, path::Path};

use crate::{
    hir::{BinaryOp, BindingId, ExprKind, Expression, FunctionId, Program, StmtKind, Statement},
    memory::{self, ActivationBindingSlot, MemoryPlan},
};
use crate::cranelift_typed::{TypedValue, ValueType, Values};
use cranelift_codegen::ir::{condcodes::FloatCC, types, AbiParam, BlockArg, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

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

fn static_function_bindings(program: &Program) -> HashMap<BindingId, FunctionId> {
    let mut assigned = HashSet::new();
    collect_assigned(&program.statements, &mut assigned);
    let mut functions = HashMap::new();

    // Resolve direct closure declarations first, then immutable aliases.
    for statement in &program.statements {
        if let StmtKind::Let { binding, value } = &statement.kind {
            if !assigned.contains(binding) {
                if let ExprKind::Closure(function) = &value.kind {
                    functions.insert(*binding, *function);
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for statement in &program.statements {
            if let StmtKind::Let { binding, value } = &statement.kind {
                if assigned.contains(binding) || functions.contains_key(binding) {
                    continue;
                }
                if let ExprKind::Read(source) = &value.kind {
                    if let Some(function) = functions.get(source).copied() {
                        functions.insert(*binding, function);
                        changed = true;
                    }
                }
            }
        }
        if !changed { break; }
    }
    functions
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
        ExprKind::Number(value) if value.is_finite() => Some(ValueType::Number),
        ExprKind::Number(_) => return Err("NaN e infinito no están soportados en funciones Cranelift".into()),
        ExprKind::Bool(_) => Some(ValueType::Bool),
        ExprKind::Read(binding) => values.get(binding).copied(),
        ExprKind::Binary { op, left, right } => {
            let left = infer_expression_type(left, values, bindings, returns)?;
            let right = infer_expression_type(right, values, bindings, returns)?;
            if left.is_some() && right.is_some() && left != right {
                return Err("Tipos incompatibles en expresión de función Cranelift".into());
            }
            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                    if left == Some(ValueType::Bool) || right == Some(ValueType::Bool) {
                        return Err("La aritmética de funciones Cranelift requiere number".into());
                    }
                    Some(ValueType::Number)
                }
                BinaryOp::Less | BinaryOp::Greater | BinaryOp::Equal | BinaryOp::NotEqual => {
                    if left == Some(ValueType::Bool) || right == Some(ValueType::Bool) {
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
        ExprKind::Call { callee, args } => {
            let function = resolve_direct_callee(callee, bindings)?;
            if let Some(result) = returns.get(&function) { Some(*result) } else { None }
        }
        _ => return Err(format!("Expresión no soportada en funciones Cranelift: {:?}", expression.kind)),
    })
}

fn infer_return_types(
    program: &Program,
    bindings: &HashMap<BindingId, FunctionId>,
) -> Result<HashMap<FunctionId, ValueType>, String> {
    let mut returns = HashMap::new();
    // Fixed-point iteration resolves forward and recursive references whenever
    // a function has a concrete base/result expression.
    for _ in 0..=program.functions.len() {
        let mut changed = false;
        for function in &program.functions {
            let mut values = HashMap::new();
            for parameter in &function.params {
                values.insert(*parameter, ValueType::Number);
            }
            let inferred = match &function.body.expression {
                Some(expression) => infer_expression_type(expression, &values, bindings, &returns)?,
                None if function.body.statements.is_empty() && function.body.implicit_zero_return => {
                    Some(ValueType::Number)
                }
                None => return Err(format!(
                    "FunctionId {} aún requiere lowering de cuerpo con sentencias",
                    function.id.0
                )),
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
    for function in &program.functions {
        if !returns.contains_key(&function.id) {
            return Err(format!("No se pudo inferir el tipo de retorno de FunctionId {}", function.id.0));
        }
    }
    Ok(returns)
}

fn lower_expression_with_calls(
    builder: &mut FunctionBuilder<'_>,
    expression: &Expression,
    values: &Values,
    bindings: &HashMap<BindingId, FunctionId>,
    returns: &HashMap<FunctionId, ValueType>,
    function_refs: &HashMap<FunctionId, cranelift_codegen::ir::FuncRef>,
    arities: &HashMap<FunctionId, usize>,
) -> Result<TypedValue, String> {
    match &expression.kind {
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
            let mut lowered_args = Vec::with_capacity(args.len());
            for argument in args {
                let value = lower_expression_with_calls(builder, argument, values, bindings, returns, function_refs, arities)?;
                if value.ty != ValueType::Number {
                    return Err("La primera ABI de funciones Cranelift solo admite parámetros number".into());
                }
                lowered_args.push(value.value);
            }
            let call = builder.ins().call(reference, &lowered_args);
            let raw = builder.inst_results(call)[0];
            match target_return {
                ValueType::Number => Ok(TypedValue { value: raw, ty: ValueType::Number }),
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
            let left = lower_expression_with_calls(builder, left, values, bindings, returns, function_refs, arities)?;
            let right = lower_expression_with_calls(builder, right, values, bindings, returns, function_refs, arities)?;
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
            let condition = lower_expression_with_calls(builder, condition, values, bindings, returns, function_refs, arities)?;
            if condition.ty != ValueType::Bool { return Err("La condición ternaria debe ser bool".into()); }

            let known_types: HashMap<_, _> = values.iter()
                .map(|(binding, value)| (*binding, value.ty)).collect();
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
            let yes = lower_expression_with_calls(builder, when_true, values, bindings, returns, function_refs, arities)?;
            if yes.ty != yes_type { return Err("Tipo inesperado en la rama verdadera".into()); }
            builder.ins().jump(merge_block, &[BlockArg::Value(yes.value)]);

            builder.switch_to_block(else_block);
            builder.seal_block(else_block);
            let no = lower_expression_with_calls(builder, when_false, values, bindings, returns, function_refs, arities)?;
            if no.ty != no_type { return Err("Tipo inesperado en la rama falsa".into()); }
            builder.ins().jump(merge_block, &[BlockArg::Value(no.value)]);

            builder.switch_to_block(merge_block);
            builder.seal_block(merge_block);
            Ok(TypedValue { value: result, ty: yes_type })
        }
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
    let returns = infer_return_types(program, &bindings)?;
    let arities: HashMap<_, _> = program.functions.iter()
        .map(|function| (function.id, function.params.len())).collect();

    for function in &program.functions {
        if !function.captures.is_empty() {
            for capture in &function.captures {
                if !bindings.contains_key(&capture.binding) {
                    return Err(format!(
                        "FunctionId {} captura BindingId {}; las celdas compartidas se implementan en la siguiente fase",
                        function.id.0, capture.binding.0
                    ));
                }
            }
        }
        let activation = memory.function_activations.get(&function.id)
            .ok_or_else(|| format!("MemoryPlan sin activación para FunctionId {}", function.id.0))?;
        if activation.parameter_slots.len() != function.params.len() {
            return Err(format!("Plan de parámetros incoherente en FunctionId {}", function.id.0));
        }
        for (index, parameter) in function.params.iter().enumerate() {
            let expected = activation.frame_slots.get(parameter)
                .copied().map(ActivationBindingSlot::Frame);
            if activation.parameter_slots.get(index) != expected.as_ref() {
                return Err(format!("El parámetro {} de FunctionId {} no ocupa un slot Frame", parameter.0, function.id.0));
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

    let mut function_refs = HashMap::new();
    let mut signatures = HashMap::new();
    for function in &program.functions {
        let mut signature = module.make_signature();
        for _ in &function.params { signature.params.push(AbiParam::new(types::F64)); }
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
            let activation = &memory.function_activations[&function.id];
            let parameters = builder.block_params(entry).to_vec();
            let mut values = Values::new();
            let mut planned_parameters = HashMap::new();
            for (argument_index, destination) in activation.parameter_slots.iter().enumerate() {
                let ActivationBindingSlot::Frame(slot) = destination else {
                    return Err(format!(
                        "FunctionId {} requiere una celda capturada para uno de sus parámetros",
                        function.id.0
                    ));
                };
                planned_parameters.insert(*slot, parameters[argument_index]);
            }
            for binding in &function.params {
                let slot = activation.frame_slots.get(binding)
                    .ok_or_else(|| format!("Falta slot Frame para parámetro {}", binding.0))?;
                let value = planned_parameters.get(slot).copied()
                    .ok_or_else(|| format!("El plan no asigna argumento al slot Frame {}", slot))?;
                values.insert(*binding, TypedValue { value, ty: ValueType::Number });
            }

            let result = match &function.body.expression {
                Some(expression) => lower_expression_with_calls(
                    &mut builder, expression, &values, &bindings, &returns, &local_function_refs, &arities
                )?,
                None if function.body.implicit_zero_return => TypedValue {
                    value: builder.ins().f64const(0.0), ty: ValueType::Number,
                },
                None => return Err(format!("FunctionId {} carece de expresión de retorno", function.id.0)),
            };
            let result = match result.ty {
                ValueType::Number => result.value,
                ValueType::Bool => {
                    let truth = builder.ins().icmp_imm(
                        cranelift_codegen::ir::condcodes::IntCC::NotEqual,
                        result.value,
                        0,
                    );
                    let yes = builder.ins().f64const(1.0);
                    let no = builder.ins().f64const(0.0);
                    builder.ins().select(truth, yes, no)
                }
            };
            builder.ins().return_(&[result]);
            builder.finalize(target);
        }
        module.define_function(function_refs[&function.id], &mut context)
            .map_err(|error| format!("No se pudo definir FunctionId {}: {error}", function.id.0))?;
        module.clear_context(&mut context);
    }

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
        let function: extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(address) };
        let result = function(argument);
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
}
