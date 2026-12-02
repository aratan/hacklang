//! Isolated AOT object-emission spike. This module deliberately does not
//! participate in `hl build` yet: it proves Cranelift can emit a native
//! object from Rust without generating C or invoking a system C compiler.

use std::path::Path;

use cranelift_codegen::ir::{types, AbiParam, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

/// Emit a minimal native object exporting `main() -> i32` and returning zero.
///
/// This is a backend/toolchain smoke test, not yet a HackLang HIR compiler.
pub fn emit_probe_object(output: &Path) -> Result<(), String> {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("is_pic", "true")
        .map_err(|error| format!("No se pudo configurar Cranelift: {error}"))?;
    let flags = settings::Flags::new(flag_builder);

    let isa_builder = cranelift_native::builder()
        .map_err(|error| format!("Target nativo no soportado: {error}"))?;
    let isa = isa_builder
        .finish(flags)
        .map_err(|error| format!("No se pudo inicializar la ISA nativa: {error}"))?;

    let object_builder = ObjectBuilder::new(
        isa,
        b"hacklang-probe",
        default_libcall_names(),
    )
    .map_err(|error| format!("No se pudo crear el módulo objeto: {error}"))?;
    let mut module = ObjectModule::new(object_builder);

    let mut signature = module.make_signature();
    signature.returns.push(AbiParam::new(types::I32));
    let function_id = module
        .declare_function("main", Linkage::Export, &signature)
        .map_err(|error| format!("No se pudo declarar main: {error}"))?;

    let frontend_config = module.target_config();
    let mut context = module.make_context();
    context.func.signature = signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        let zero = builder.ins().iconst(types::I32, 0);
        builder.ins().return_(&[zero]);
        builder.finalize(frontend_config);
    }

    module
        .define_function(function_id, &mut context)
        .map_err(|error| format!("No se pudo generar main: {error}"))?;
    module.clear_context(&mut context);

    let object = module.finish().object.write()
        .map_err(|error| format!("No se pudo serializar el objeto nativo: {error}"))?;
    std::fs::write(output, object)
        .map_err(|error| format!("No se pudo escribir {}: {error}", output.display()))
}



/// Lower a straight-line numeric HIR statement sequence to a native object.
///
/// Supported statements: numeric let, assignment to an existing numeric
/// binding, nested blocks, and return. Every binding is represented by an
/// SSA Cranelift value; branches, loops, calls and I/O remain unsupported.
pub fn emit_numeric_statements_object(
    statements: &[crate::hir::Statement],
    output: &Path,
) -> Result<(), String> {
    use crate::hir::{BindingId, ExprKind, Statement, StmtKind};
    use std::collections::HashMap;

    fn lower_expr(
        builder: &mut FunctionBuilder<'_>,
        expression: &crate::hir::Expression,
        values: &HashMap<BindingId, cranelift_codegen::ir::Value>,
    ) -> Result<cranelift_codegen::ir::Value, String> {
        use crate::hir::BinaryOp;
        match &expression.kind {
            ExprKind::Number(value) if value.is_finite() => Ok(builder.ins().f64const(*value)),
            ExprKind::Number(_) => Err("NaN e infinito no backend Cranelift aún no están soportados".into()),
            ExprKind::Read(binding) => values.get(binding).copied()
                .ok_or_else(|| format!("Binding numérico {:?} no inicializado", binding)),
            ExprKind::Binary { op, left, right } => {
                let left = lower_expr(builder, left, values)?;
                let right = lower_expr(builder, right, values)?;
                match op {
                    BinaryOp::Add => Ok(builder.ins().fadd(left, right)),
                    BinaryOp::Sub => Ok(builder.ins().fsub(left, right)),
                    BinaryOp::Mul => Ok(builder.ins().fmul(left, right)),
                    BinaryOp::Div => Ok(builder.ins().fdiv(left, right)),
                    _ => Err("Comparaciones aún no soportadas en el lowering numérico".into()),
                }
            }
            _ => Err("Expresión no soportada en el lowering numérico".into()),
        }
    }

    fn lower_statements(
        builder: &mut FunctionBuilder<'_>,
        statements: &[Statement],
        values: &mut HashMap<BindingId, cranelift_codegen::ir::Value>,
    ) -> Result<Option<cranelift_codegen::ir::Value>, String> {
        for statement in statements {
            match &statement.kind {
                StmtKind::Let { binding, value } => {
                    let value = lower_expr(builder, value, values)?;
                    values.insert(*binding, value);
                }
                StmtKind::Assign { binding, value } => {
                    if !values.contains_key(binding) {
                        return Err(format!("Asignación a binding numérico {:?} no inicializado", binding));
                    }
                    let value = lower_expr(builder, value, values)?;
                    values.insert(*binding, value);
                }
                StmtKind::Block { statements, .. } => {
                    if let Some(value) = lower_statements(builder, statements, values)? {
                        return Ok(Some(value));
                    }
                }
                StmtKind::Return(expression) => {
                    return Ok(Some(lower_expr(builder, expression, values)?));
                }
                _ => return Err("Sentencia aún no soportada en el backend numérico Cranelift".into()),
            }
        }
        Ok(None)
    }

    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
    let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(isa, b"hacklang-hir-statements", default_libcall_names())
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
        let mut values = HashMap::new();
        let result = lower_statements(&mut builder, statements, &mut values)?
            .unwrap_or_else(|| builder.ins().f64const(0.0));
        builder.ins().return_(&[result]);
        builder.finalize(frontend_config);
    }
    module.define_function(function_id, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let object = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, object).map_err(|error| format!("No se pudo escribir el objeto: {error}"))
}

/// Lower a numeric HIR expression to a native object exporting
/// `hl_entry() -> f64`. The initial supported subset is deliberately small:
/// finite numeric literals and +, -, *, /. It is the first real HIR→Cranelift
/// path; it does not yet compile complete HackLang programs.
pub fn emit_numeric_expression_object(
    expression: &crate::hir::Expression,
    output: &Path,
) -> Result<(), String> {
    use crate::hir::{BinaryOp, ExprKind};

    fn lower(
        builder: &mut FunctionBuilder<'_>,
        expression: &crate::hir::Expression,
    ) -> Result<cranelift_codegen::ir::Value, String> {
        match &expression.kind {
            ExprKind::Number(value) if value.is_finite() => {
                Ok(builder.ins().f64const(*value))
            }
            ExprKind::Number(_) => Err("NaN e infinito no backend Cranelift aún no están soportados".into()),
            ExprKind::Binary { op, left, right } => {
                let left = lower(builder, left)?;
                let right = lower(builder, right)?;
                match op {
                    BinaryOp::Add => Ok(builder.ins().fadd(left, right)),
                    BinaryOp::Sub => Ok(builder.ins().fsub(left, right)),
                    BinaryOp::Mul => Ok(builder.ins().fmul(left, right)),
                    BinaryOp::Div => Ok(builder.ins().fdiv(left, right)),
                    _ => Err("Operador no soportado por el lowering numérico Cranelift".into()),
                }
            }
            _ => Err("Expresión HIR no soportada por el lowering numérico Cranelift".into()),
        }
    }

    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
    let flags = settings::Flags::new(flag_builder);
    let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
    let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
    let object_builder = ObjectBuilder::new(isa, b"hacklang-hir", default_libcall_names())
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
        let value = lower(&mut builder, expression)?;
        builder.ins().return_(&[value]);
        builder.finalize(frontend_config);
    }
    module.define_function(function_id, &mut context).map_err(|error| error.to_string())?;
    module.clear_context(&mut context);
    let object = module.finish().object.write().map_err(|error| error.to_string())?;
    std::fs::write(output, object).map_err(|error| format!("No se pudo escribir el objeto: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{emit_numeric_expression_object, emit_numeric_statements_object, emit_probe_object};

    #[test]
    fn lowers_numeric_hir_bindings_and_assignments_to_object() {
        use crate::hir::{BindingId, BinaryOp, ExprId, ExprKind, Expression, Statement, StmtId, StmtKind};
        let number = |id, value| Expression { id: ExprId(id), kind: ExprKind::Number(value) };
        let read = |id, binding| Expression { id: ExprId(id), kind: ExprKind::Read(BindingId(binding)) };
        let binary = |id, op, left, right| Expression {
            id: ExprId(id),
            kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) },
        };
        let statements = vec![
            Statement { id: StmtId(0), kind: StmtKind::Let { binding: BindingId(0), value: number(0, 6.0) } },
            Statement { id: StmtId(1), kind: StmtKind::Let {
                binding: BindingId(1),
                value: binary(3, BinaryOp::Add, read(1, 0), number(2, 7.0)),
            }},
            Statement { id: StmtId(2), kind: StmtKind::Assign {
                binding: BindingId(0),
                value: binary(6, BinaryOp::Mul, read(4, 1), number(5, 2.0)),
            }},
            Statement { id: StmtId(3), kind: StmtKind::Return(read(7, 0)) },
        ];
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-bindings-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_numeric_statements_object(&statements, &path).expect("lower numeric bindings");
        let bytes = std::fs::read(&path).expect("read bindings object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove bindings object");
    }

    #[test]
    fn lowers_numeric_hir_expression_to_native_object() {
        use crate::hir::{BinaryOp, ExprId, ExprKind, Expression};

        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Binary {
                op: BinaryOp::Mul,
                left: Box::new(Expression { id: ExprId(0), kind: ExprKind::Number(6.0) }),
                right: Box::new(Expression { id: ExprId(1), kind: ExprKind::Number(7.0) }),
            },
        };
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-hir-{}.o", std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_numeric_expression_object(&expression, &path).expect("lower numeric HIR");
        let bytes = std::fs::read(&path).expect("read HIR object");
        assert!(!bytes.is_empty());
        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"));
        std::fs::remove_file(path).expect("remove HIR object");
    }

    #[test]
    fn emits_native_object_without_a_c_compiler() {
        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-probe-{}.o",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        emit_probe_object(&path).expect("Cranelift object emission");
        let bytes = std::fs::read(&path).expect("read emitted object");
        assert!(!bytes.is_empty(), "object file must not be empty");

        #[cfg(target_os = "linux")]
        assert!(bytes.starts_with(b"\x7fELF"), "expected an ELF object");

        std::fs::remove_file(path).expect("remove emitted object");
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn executes_emitted_hir_object_and_returns_42() {
        use crate::hir::{BinaryOp, ExprId, ExprKind, Expression};
        use std::ffi::{c_void, CString};
        use std::os::raw::c_char;
        use std::process::Command;

        #[link(name = "dl")]
        unsafe extern "C" {
            fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> i32;
        }

        let expression = Expression {
            id: ExprId(2),
            kind: ExprKind::Binary {
                op: BinaryOp::Mul,
                left: Box::new(Expression {
                    id: ExprId(0),
                    kind: ExprKind::Number(6.0),
                }),
                right: Box::new(Expression {
                    id: ExprId(1),
                    kind: ExprKind::Number(7.0),
                }),
            },
        };

        let stem = format!("hacklang-cranelift-exec-{}", std::process::id());
        let object = std::env::temp_dir().join(format!("{stem}.o"));
        let shared = std::env::temp_dir().join(format!("{stem}.so"));
        let _ = std::fs::remove_file(&object);
        let _ = std::fs::remove_file(&shared);

        emit_numeric_expression_object(&expression, &object)
            .expect("emit Cranelift object");

        let bytes = std::fs::read(&object).expect("read emitted object");
        assert!(bytes.starts_with(b"\x7fELF"), "expected ELF object");

        let link = Command::new("ld")
            .arg("-shared")
            .arg("-o")
            .arg(&shared)
            .arg(&object)
            .output()
            .expect("run system linker (ld), without GCC or Clang");
        assert!(
            link.status.success(),
            "ld failed: {}",
            String::from_utf8_lossy(&link.stderr)
        );

        let library_path = CString::new(shared.to_string_lossy().as_bytes())
            .expect("library path contains no NUL");
        let symbol = CString::new("hl_entry").expect("static symbol");
        let handle = unsafe { dlopen(library_path.as_ptr(), 2) };
        assert!(!handle.is_null(), "dlopen failed for generated shared object");

        let address = unsafe { dlsym(handle, symbol.as_ptr()) };
        assert!(!address.is_null(), "exported symbol hl_entry not found");
        let entry: unsafe extern "C" fn() -> f64 = unsafe { std::mem::transmute(address) };
        let actual = unsafe { entry() };
        assert_eq!(actual, 42.0, "generated native code returned wrong value");

        let close_status = unsafe { dlclose(handle) };
        assert_eq!(close_status, 0, "dlclose failed");
        std::fs::remove_file(object).expect("remove object");
        std::fs::remove_file(shared).expect("remove shared object");
    }


    #[test]
    fn lowers_real_ast_through_hir_into_cranelift_object() {
        use crate::ast::{
            AssignStatement, Expression as AstExpr, LetStatement, Program as AstProgram,
            Statement as AstStmt,
        };
        use crate::lexer::Token;

        let number = |value| AstExpr::NumberLiteral(value);
        let ident = |name: &str| AstExpr::Identifier(name.to_string());
        let binary = |left, operator, right| AstExpr::Infix {
            left: Box::new(left),
            operator,
            right: Box::new(right),
        };

        let function = AstStmt::Let(LetStatement {
            name: "calculate".into(),
            value: AstExpr::Lambda {
                params: vec![],
                body: Box::new(AstExpr::Block(vec![
                    AstStmt::Let(LetStatement { name: "a".into(), value: number(6.0) }),
                    AstStmt::Let(LetStatement {
                        name: "b".into(),
                        value: binary(ident("a"), Token::Plus, number(7.0)),
                    }),
                    AstStmt::Assign(AssignStatement {
                        name: "a".into(),
                        value: binary(ident("b"), Token::Star, number(2.0)),
                    }),
                    AstStmt::Return(ident("a")),
                ])),
            },
        });

        let hir = crate::hir::lower(&AstProgram { statements: vec![function] })
            .expect("lower real AST into HIR");
        assert_eq!(hir.functions.len(), 1);
        let statements = &hir.functions[0].body.statements;
        assert_eq!(statements.len(), 4);

        let path = std::env::temp_dir().join(format!(
            "hacklang-cranelift-ast-hir-{}.o",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        emit_numeric_statements_object(statements, &path)
            .expect("lower AST-derived HIR into Cranelift object");
        let object = std::fs::read(&path).expect("read generated object");
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            use std::ffi::{c_void, CString};
            use std::os::raw::c_char;
            use std::process::Command;

            assert!(object.starts_with(b"\\x7fELF"), "expected ELF object");
            let shared = path.with_extension("so");
            let _ = std::fs::remove_file(&shared);
            let link = Command::new("ld")
                .arg("-shared")
                .arg("-o")
                .arg(&shared)
                .arg(&path)
                .output()
                .expect("run system linker for AST-derived HIR object");
            assert!(
                link.status.success(),
                "ld failed: {}",
                String::from_utf8_lossy(&link.stderr)
            );

            #[link(name = "dl")]
            unsafe extern "C" {
                fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
                fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
                fn dlclose(handle: *mut c_void) -> i32;
            }

            let library_path = CString::new(shared.to_string_lossy().as_bytes())
                .expect("library path contains no NUL");
            let symbol = CString::new("hl_entry").expect("static symbol");
            let handle = unsafe { dlopen(library_path.as_ptr(), 2) };
            assert!(!handle.is_null(), "dlopen failed for AST-derived object");
            let address = unsafe { dlsym(handle, symbol.as_ptr()) };
            assert!(!address.is_null(), "hl_entry not found in AST-derived object");
            let entry: unsafe extern "C" fn() -> f64 =
                unsafe { std::mem::transmute(address) };
            assert_eq!(unsafe { entry() }, 26.0, "AST/HIR native result mismatch");
            assert_eq!(unsafe { dlclose(handle) }, 0, "dlclose failed");
            std::fs::remove_file(&shared).expect("remove shared object");
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        assert!(!object.is_empty(), "expected a non-empty native object");
        std::fs::remove_file(path).expect("remove generated object");
    }

}
