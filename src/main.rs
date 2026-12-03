// src/main.rs

use std::env;
use std::fs;
use std::process::ExitCode;
use std::time::Duration;

// Un único front-end compartido para run/check/build.
mod lexer;
mod diagnostic;
mod ast;
mod hir;
mod capture;
mod memory;
mod region;
mod hir_native;
mod parser;
mod evaluador;
mod stdlib_io;
mod stdlib_fs;
mod type_checker;
mod formatter;
mod native;
mod cranelift_typed;
mod cranelift_control;
mod cranelift_functions;
mod cranelift_runtime;
mod cranelift_runtime_value;
mod cranelift_runtime_link;
mod cranelift_aggregates;

#[cfg(test)]
mod frontend_fuzz;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Run,
    Check,
    Build,
    CraneliftRun,
}

#[derive(Debug, Default)]
struct Cli {
    command: Option<Command>,
    filename: Option<String>,
    output: Option<String>,
    compact: bool,
    format: bool,
    diagnostics_json: bool,
    max_parse_depth: Option<usize>,
    max_eval_depth: Option<usize>,
    max_eval_steps: Option<usize>,
    max_eval_millis: Option<u64>,
}

fn usage() -> &'static str {
    "Uso:
  hl [run] [--compact] [--format] [--diagnostics-json] [--max-parse-depth N] [--max-eval-depth N] [--max-eval-steps N] [--max-eval-millis N] <archivo.hl>
  hl check [--compact] [--diagnostics-json] [--max-parse-depth N] <archivo.hl>
  hl build [--compact] [--max-parse-depth N] [--diagnostics-json] <archivo.hl> [-o <ejecutable>]
  hl cranelift-run [--compact] [--max-parse-depth N] [--max-eval-steps N] <archivo.hl>

La forma legacy 'hl <archivo.hl>' equivale a 'hl run <archivo.hl>'."
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut index = 0;

    if let Some(first) = args.first() {
        cli.command = match first.as_str() {
            "run" => Some(Command::Run),
            "check" => Some(Command::Check),
            "build" => Some(Command::Build),
            "cranelift-run" => Some(Command::CraneliftRun),
            _ => None,
        };
        if cli.command.is_some() {
            index = 1;
        }
    }

    while index < args.len() {
        match args[index].as_str() {
            "--compact" => cli.compact = true,
            "--format" => cli.format = true,
            "--diagnostics-json" => cli.diagnostics_json = true,
            "--max-parse-depth" => {
                index += 1;
                let value = args.get(index).ok_or("Falta el valor de --max-parse-depth")?;
                let depth = value.parse::<usize>().map_err(|_| "--max-parse-depth requiere un entero positivo")?;
                if depth == 0 { return Err("--max-parse-depth debe ser mayor que cero".to_string()); }
                cli.max_parse_depth = Some(depth);
            }
            "--max-eval-depth" => {
                index += 1;
                let value = args.get(index).ok_or("Falta el valor de --max-eval-depth")?;
                let depth = value.parse::<usize>().map_err(|_| "--max-eval-depth requiere un entero positivo")?;
                if depth == 0 { return Err("--max-eval-depth debe ser mayor que cero".to_string()); }
                cli.max_eval_depth = Some(depth);
            }
            "--max-eval-steps" => {
                index += 1;
                let value = args.get(index).ok_or("Falta el valor de --max-eval-steps")?;
                let steps = value.parse::<usize>().map_err(|_| "--max-eval-steps requiere un entero positivo")?;
                if steps == 0 { return Err("--max-eval-steps debe ser mayor que cero".to_string()); }
                cli.max_eval_steps = Some(steps);
            }
            "--max-eval-millis" => {
                index += 1;
                let value = args.get(index).ok_or("Falta el valor de --max-eval-millis")?;
                let millis = value.parse::<u64>().map_err(|_| "--max-eval-millis requiere un entero positivo")?;
                if millis == 0 { return Err("--max-eval-millis debe ser mayor que cero".to_string()); }
                cli.max_eval_millis = Some(millis);
            }
            "-o" => {
                index += 1;
                let output = args.get(index).ok_or("Falta la ruta después de -o")?;
                if output.starts_with('-') {
                    return Err("La ruta de salida después de -o no es válida".to_string());
                }
                cli.output = Some(output.clone());
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opción desconocida: {arg}"));
            }
            filename => {
                if cli.filename.replace(filename.to_string()).is_some() {
                    return Err("Solo se permite un archivo fuente".to_string());
                }
            }
        }
        index += 1;
    }

    if cli.filename.is_none() {
        return Err(usage().to_string());
    }
    if cli.format && cli.command == Some(Command::Check) {
        return Err("--format no se puede combinar con 'check'".to_string());
    }
    if cli.format && cli.command == Some(Command::CraneliftRun) {
        return Err("--format no se puede combinar con 'cranelift-run'".to_string());
    }
    if cli.command == Some(Command::CraneliftRun) && (cli.max_eval_depth.is_some() || cli.max_eval_millis.is_some()) {
        return Err("'cranelift-run' solo admite --max-eval-steps; profundidad/tiempo son límites del intérprete".to_string());
    }
    if cli.diagnostics_json && cli.format {
        return Err("--diagnostics-json y --format son modos excluyentes".to_string());
    }
    if (cli.max_eval_depth.is_some() || cli.max_eval_steps.is_some() || cli.max_eval_millis.is_some()) && matches!(cli.command, Some(Command::Check | Command::Build)) {
        return Err("--max-eval-depth, --max-eval-steps y --max-eval-millis solo se admiten con 'run'".to_string());
    }
    if cli.output.is_some() && cli.command != Some(Command::Build) {
        return Err("-o solo se admite con 'build'".to_string());
    }
    if cli.command == Some(Command::Build) && cli.format {
        return Err("'build' no admite --format ni --diagnostics-json".to_string());
    }

    Ok(cli)
}


fn run_cranelift_program(program: &ast::Program, max_eval_steps: usize) -> ExitCode {
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        let _ = (program, max_eval_steps);
        eprintln!("cranelift-run está disponible actualmente solo en Linux x86_64");
        return ExitCode::from(2);
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        use std::ffi::{CStr, CString, c_char, c_void};
        use std::os::unix::ffi::OsStrExt;
        use std::process::Command;
        use std::sync::atomic::{AtomicU64, Ordering};

        #[link(name = "dl")]
        unsafe extern "C" {
            fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> i32;
            fn dlerror() -> *const c_char;
        }

        static NEXT_OBJECT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_OBJECT.fetch_add(1, Ordering::Relaxed);
        let stem = format!("hl-cranelift-{}-{id}", std::process::id());
        let object = std::env::temp_dir().join(format!("{stem}.o"));
        let shared = std::env::temp_dir().join(format!("{stem}.so"));

        let hir = match hir::lower(program) {
            Ok(hir) => hir,
            Err(error) => {
                eprintln!("Error al bajar AST a HIR para Cranelift: {error}");
                return ExitCode::from(1);
            }
        };
        let memory_plan = memory::plan(&hir);
        if let Err(error) = cranelift_functions::emit_function_object(&hir, &memory_plan, &object) {
            eprintln!("Error al generar objeto Cranelift: {error}");
            let _ = fs::remove_file(&object);
            return ExitCode::from(1);
        }

        let link = match Command::new("ld")
            .arg("-shared")
            .arg("-o")
            .arg(&shared)
            .arg(&object)
            .output()
        {
            Ok(output) => output,
            Err(error) => {
                eprintln!("No se pudo ejecutar ld para enlazar el objeto Cranelift: {error}");
                let _ = fs::remove_file(&object);
                return ExitCode::from(1);
            }
        };
        if !link.status.success() {
            eprintln!("Error enlazando objeto Cranelift: {}", String::from_utf8_lossy(&link.stderr));
            let _ = fs::remove_file(&object);
            let _ = fs::remove_file(&shared);
            return ExitCode::from(1);
        }

        let library_path = match CString::new(shared.as_os_str().as_bytes()) {
            Ok(path) => path,
            Err(_) => {
                eprintln!("La ruta temporal del módulo Cranelift contiene NUL");
                let _ = fs::remove_file(&object);
                let _ = fs::remove_file(&shared);
                return ExitCode::from(1);
            }
        };
        let handle = unsafe { dlopen(library_path.as_ptr(), 2) }; // RTLD_NOW
        if handle.is_null() {
            let error = unsafe { dlerror() };
            let detail = if error.is_null() { "error desconocido".to_string() } else {
                unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned()
            };
            eprintln!("No se pudo cargar el módulo Cranelift: {detail}");
            let _ = fs::remove_file(&object);
            let _ = fs::remove_file(&shared);
            return ExitCode::from(1);
        }

        let symbol = CString::new("hl_entry").expect("símbolo estático válido");
        let address = unsafe { dlsym(handle, symbol.as_ptr()) };
        if address.is_null() {
            eprintln!("El módulo Cranelift no exporta hl_entry");
            unsafe { dlclose(handle); }
            let _ = fs::remove_file(&object);
            let _ = fs::remove_file(&shared);
            return ExitCode::from(1);
        }

        let mut context: *mut cranelift_runtime_value::HlCraneliftContext = std::ptr::null_mut();
        let create_status = cranelift_runtime_value::hl_cranelift_context_create(
            max_eval_steps as u64,
            64 * 1024 * 1024,
            &mut context,
        );
        if create_status != cranelift_runtime_value::HL_RUNTIME_OK {
            eprintln!("No se pudo crear el contexto Cranelift: status {create_status}");
            unsafe { dlclose(handle); }
            let _ = fs::remove_file(&object);
            let _ = fs::remove_file(&shared);
            return ExitCode::from(1);
        }

        let entry: unsafe extern "C" fn(*mut c_void) -> f64 = unsafe { std::mem::transmute(address) };
        let _result = unsafe { entry(context.cast::<c_void>()) };

        let mut error_message = [0u8; 1024];
        let mut error_length = 0usize;
        let mut error_code = 0i32;
        let diagnostic_status = cranelift_runtime_value::hl_cranelift_context_last_error(
            context,
            error_message.as_mut_ptr(),
            error_message.len(),
            &mut error_length,
            &mut error_code,
        );

        let exit = if diagnostic_status != cranelift_runtime_value::HL_RUNTIME_OK {
            eprintln!("No se pudo recuperar el diagnóstico Cranelift: status {diagnostic_status}");
            ExitCode::from(1)
        } else if error_code != cranelift_runtime_value::HL_RUNTIME_OK {
            eprintln!(
                "Error en tiempo de ejecución Cranelift ({error_code}): {}",
                String::from_utf8_lossy(&error_message[..error_length])
            );
            ExitCode::from(1)
        } else {
            let mut output = vec![0u8; 1024 * 1024];
            let mut output_length = 0usize;
            let output_status = cranelift_runtime_value::hl_cranelift_context_output_copy(
                context,
                output.as_mut_ptr(),
                output.len(),
                &mut output_length,
            );
            if output_status != cranelift_runtime_value::HL_RUNTIME_OK {
                eprintln!("No se pudo recuperar la salida Cranelift: status {output_status}");
                ExitCode::from(1)
            } else if let Err(error) = std::io::Write::write_all(&mut std::io::stdout().lock(), &output[..output_length]) {
                eprintln!("No se pudo escribir la salida Cranelift: {error}");
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        };

        let destroy_status = cranelift_runtime_value::hl_cranelift_context_destroy(context);
        if destroy_status != cranelift_runtime_value::HL_RUNTIME_OK {
            eprintln!("No se pudo destruir el contexto Cranelift: status {destroy_status}");
        }
        unsafe { dlclose(handle); }
        let _ = fs::remove_file(&object);
        let _ = fs::remove_file(&shared);
        exit
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };

    let command = cli.command.unwrap_or(Command::Run);

    let filename = cli.filename.as_deref().expect("parse_args valida filename");
    let source_code = match fs::read_to_string(filename) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Error: No se pudo leer el archivo '{filename}': {error}");
            return ExitCode::from(1);
        }
    };

    // Front-end único: los tres comandos reutilizan lexer y parser.
    let mut lexer = lexer::Lexer::new(source_code);
    let tokens = match lexer.tokenize_spanned_diagnostic() {
        Ok(tokens) => tokens,
        Err(diagnostic) => {
            if cli.diagnostics_json {
                println!("[{}]", diagnostic.to_json());
            } else {
                eprintln!("Error léxico: {diagnostic}");
            }
            return ExitCode::from(1);
        }
    };

    let max_parse_depth = cli.max_parse_depth.unwrap_or(256);
    let mut parser = if cli.compact {
        parser::Parser::new_compact_spanned_with_max_depth(tokens, max_parse_depth)
    } else {
        parser::Parser::new_spanned_with_max_depth(tokens, max_parse_depth)
    };
    let (ast, source_spans) = match parser.parse_program_with_spans_diagnostic() {
        Ok(parsed) => parsed,
        Err(diagnostic) => {
            if cli.diagnostics_json {
                println!("[{}]", diagnostic.to_json());
            } else {
                eprintln!("Error de análisis sintáctico: {diagnostic}");
            }
            return ExitCode::from(1);
        }
    };

    if command == Command::Build {
        let output = cli.output.as_deref().map(std::path::Path::new);
        match native::compile_to_executable_with_spans_diagnostic(&ast, &source_spans, std::path::Path::new(filename), output) {
            Ok(executable) => {
                println!("Ejecutable nativo generado: {}", executable.display());
                return ExitCode::SUCCESS;
            }
            Err(diagnostic) => {
                if cli.diagnostics_json {
                    println!("[{}]", diagnostic.to_json());
                } else {
                    eprintln!("Error de compilación nativa: {diagnostic}");
                }
                return ExitCode::from(1);
            }
        }
    }

    if cli.format {
        println!("{}", formatter::format_program(&ast));
        return ExitCode::SUCCESS;
    }

    let diagnostics = type_checker::TypeChecker::check_with_spans(&ast, &source_spans);
    if cli.diagnostics_json {
        let items = diagnostics.iter()
            .map(|diagnostic| diagnostic.to_json())
            .collect::<Vec<_>>();
        println!("[{}]", items.join(","));
        return ExitCode::SUCCESS;
    }

    if command == Command::Check {
        if diagnostics.is_empty() {
            println!("Análisis estático: sin incompatibilidades detectadas.");
        } else {
            for diagnostic in &diagnostics {
                println!("{diagnostic}");
            }
            eprintln!("Análisis completado: {} aviso(s).", diagnostics.len());
        }
        return ExitCode::SUCCESS;
    }

    if command != Command::CraneliftRun {
        if diagnostics.is_empty() {
            println!("Análisis estático: sin incompatibilidades detectadas.");
        } else {
            eprintln!("Análisis estático: {} aviso(s):", diagnostics.len());
            for diagnostic in &diagnostics {
                eprintln!("  - {diagnostic}");
            }
        }
    } else if !diagnostics.is_empty() {
        eprintln!("Análisis estático: {} aviso(s):", diagnostics.len());
        for diagnostic in &diagnostics {
            eprintln!("  - {diagnostic}");
        }
    }

    if command == Command::CraneliftRun {
        return run_cranelift_program(
            &ast,
            cli.max_eval_steps.unwrap_or(evaluador::DEFAULT_MAX_EVAL_STEPS),
        );
    }

    println!("--- Ejecutando código Hacklang ---");
    let configured_eval_millis = env::var("HACKLANG_MAX_EVAL_MILLIS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(evaluador::DEFAULT_MAX_EVAL_MILLIS);
    let mut evaluator = evaluador::Evaluator::new_with_resource_limits(
        cli.max_eval_depth.unwrap_or(256),
        cli.max_eval_steps.unwrap_or(evaluador::DEFAULT_MAX_EVAL_STEPS),
        Duration::from_millis(cli.max_eval_millis.unwrap_or(configured_eval_millis)),
    );
    match evaluator.evaluate_with_spans_diagnostic(&ast, &source_spans) {
        Ok(()) => {
            println!("--------------------------------");
            println!("Programa finalizado sin errores.");
            ExitCode::SUCCESS
        }
        Err(diagnostic) => {
            if cli.diagnostics_json {
                println!("[{}]", diagnostic.to_json());
            } else {
                eprintln!("\nError en tiempo de ejecución: {diagnostic}");
            }
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    run()
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn legacy_invocation_defaults_to_run() {
        let cli = parse_args(&args(&["program.hl"])).unwrap();
        assert_eq!(cli.command, None);
        assert_eq!(cli.filename.as_deref(), Some("program.hl"));
    }

    #[test]
    fn explicit_run_check_and_cranelift_are_parsed() {
        assert_eq!(parse_args(&args(&["run", "program.hl"])).unwrap().command, Some(Command::Run));
        assert_eq!(parse_args(&args(&["check", "program.hl"])).unwrap().command, Some(Command::Check));
        assert_eq!(parse_args(&args(&["cranelift-run", "program.hl"])).unwrap().command, Some(Command::CraneliftRun));
        let native = parse_args(&args(&["cranelift-run", "--max-eval-steps", "100", "program.hl"])).unwrap();
        assert_eq!(native.max_eval_steps, Some(100));
        assert!(parse_args(&args(&["cranelift-run", "--max-eval-depth", "10", "program.hl"])).is_err());
    }

    #[test]
    fn build_output_path_is_parsed() {
        let cli = parse_args(&args(&["build", "program.hl", "-o", "app"])).unwrap();
        assert_eq!(cli.command, Some(Command::Build));
        assert_eq!(cli.output.as_deref(), Some("app"));
    }

    #[test]
    fn configurable_depth_limits_are_parsed_and_validated() {
        let cli = parse_args(&args(&["run", "--max-parse-depth", "512", "--max-eval-depth", "128", "program.hl"])).unwrap();
        assert_eq!(cli.max_parse_depth, Some(512));
        assert_eq!(cli.max_eval_depth, Some(128));
        assert!(parse_args(&args(&["run", "--max-parse-depth", "0", "program.hl"])).is_err());
        assert!(parse_args(&args(&["run", "--max-eval-depth", "abc", "program.hl"])).is_err());
        assert!(parse_args(&args(&["check", "--max-eval-depth", "32", "program.hl"])).is_err());
    }

    #[test]
    fn instruction_budget_flag_is_parsed_and_validated() {
        let cli = parse_args(&args(&["run", "--max-eval-steps", "500", "program.hl"])).unwrap();
        assert_eq!(cli.max_eval_steps, Some(500));
        assert!(parse_args(&args(&["run", "--max-eval-steps", "0", "program.hl"])).is_err());
        assert!(parse_args(&args(&["run", "--max-eval-steps", "abc", "program.hl"])).is_err());
        assert!(parse_args(&args(&["check", "--max-eval-steps", "500", "program.hl"])).is_err());
        assert!(parse_args(&args(&["build", "--max-eval-steps", "500", "program.hl"])).is_err());
    }

    #[test]
    fn evaluation_time_budget_flag_is_parsed_and_validated() {
        let cli = parse_args(&args(&["run", "--max-eval-millis", "250", "program.hl"])).unwrap();
        assert_eq!(cli.max_eval_millis, Some(250));
        assert!(parse_args(&args(&["run", "--max-eval-millis", "0", "program.hl"])).is_err());
        assert!(parse_args(&args(&["run", "--max-eval-millis", "abc", "program.hl"])).is_err());
        assert!(parse_args(&args(&["check", "--max-eval-millis", "250", "program.hl"])).is_err());
        assert!(parse_args(&args(&["build", "--max-eval-millis", "250", "program.hl"])).is_err());
    }

    #[test]
    fn build_allows_json_diagnostics_but_not_formatting() {
        let cli = parse_args(&args(&["build", "--diagnostics-json", "program.hl"])).unwrap();
        assert_eq!(cli.command, Some(Command::Build));
        assert!(cli.diagnostics_json);
        assert!(parse_args(&args(&["build", "--format", "program.hl"])).is_err());
    }

    #[test]
    fn rejects_duplicate_source_files_and_invalid_flag_combinations() {
        assert!(parse_args(&args(&["run", "a.hl", "b.hl"])).is_err());
        assert!(parse_args(&args(&["check", "--format", "a.hl"])).is_err());
        assert!(parse_args(&args(&["run", "-o", "app", "a.hl"])).is_err());
    }
}
