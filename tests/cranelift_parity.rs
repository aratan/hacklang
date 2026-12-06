use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

fn fixture(name: &str, source_text: &str) -> (PathBuf, PathBuf) {
    let id = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "hacklang-cranelift-parity-{}-{id}",
        std::process::id()
    ));
    fs::create_dir(&directory).expect("create isolated test directory");
    let source = directory.join(format!("{name}.hl"));
    fs::write(&source, source_text).expect("write HackLang fixture");
    (directory, source)
}

fn run(command: &str, source: &PathBuf) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg(command)
        .arg(source)
        .output()
        .expect("run HackLang command")
}

fn interpreter_program_output(output: &Output) -> String {
    let stdout = String::from_utf8(output.stdout.clone()).expect("interpreter stdout must be UTF-8");
    let start_marker = "--- Ejecutando código Hacklang ---\n";
    let end_marker = "--------------------------------\nPrograma finalizado sin errores.\n";
    let start = stdout.find(start_marker).expect("interpreter start marker")
        + start_marker.len();
    let end = stdout[start..].find(end_marker)
        .map(|offset| start + offset)
        .expect("interpreter completion marker");
    stdout[start..end].to_string()
}

fn assert_cranelift_matches_interpreter(name: &str, source_text: &str) {
    let (directory, source) = fixture(name, source_text);
    let interpreter = run("run", &source);
    assert!(
        interpreter.status.success(),
        "{name}: interpreter failed: {}",
        String::from_utf8_lossy(&interpreter.stderr)
    );

    let cranelift = run("cranelift-run", &source);
    assert!(
        cranelift.status.success(),
        "{name}: Cranelift failed: {}",
        String::from_utf8_lossy(&cranelift.stderr)
    );

    let expected = interpreter_program_output(&interpreter);
    let actual = String::from_utf8(cranelift.stdout).expect("Cranelift stdout must be UTF-8");
    assert_eq!(
        actual,
        expected,
        "{name}: interpreter/Cranelift output differs; Cranelift stderr: {}",
        String::from_utf8_lossy(&cranelift.stderr)
    );

    let native_executable = directory.join("native-backend");
    let build = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&native_executable)
        .current_dir(&directory)
        .output()
        .expect("build C-backend differential fixture");
    assert!(
        build.status.success(),
        "{name}: C backend build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let native = Command::new(&native_executable)
        .current_dir(&directory)
        .output()
        .expect("run C-backend differential fixture");
    assert!(
        native.status.success(),
        "{name}: C backend failed: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(
        String::from_utf8(native.stdout).expect("C backend stdout must be UTF-8"),
        expected,
        "{name}: interpreter/C backend output differs"
    );

    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn module_control_flow_matches_interpreter() {
    assert_cranelift_matches_interpreter(
        "module_control_flow",
        r#"
let index = 0;
let first = true;
while (true) (
    index = index + 1;
    if (first) (
        first = false;
        continue;
    ) else (
        break;
    )
)
print index;
"#,
    );
}

#[test]
fn module_direct_calls_and_early_returns_match_interpreter() {
    assert_cranelift_matches_interpreter(
        "module_function_returns",
        r#"
let choose = |value| (
    if (value > 0) (
        return value * 2;
    )
    return 0;
);
print choose(5);
print choose(0);
"#,
    );
}

#[test]
fn module_scalar_string_and_closure_expressions_match_interpreter() {
    assert_cranelift_matches_interpreter(
        "module_expression_coverage",
        r#"
let factorial = |n| n < 2 ? 1 : n * factorial(n - 1);
let factory = |base| (
    let add = |value| base + value;
    return add(5);
);
print (2 + 3) * 4;
print true ? 1 : 0;
print factorial(5);
print factory(10);
let text = "aé🙂";
print len(text);
print text[1];
"#,
    );
}

#[test]
fn module_aggregate_copy_and_index_mutation_match_interpreter() {
    assert_cranelift_matches_interpreter(
        "module_aggregate_copy",
        r#"
let values = [1, 2, 3];
let copied = values;
copied[0] = 9;
print values[0];
print copied[0];
print len(copied);
let entries = @("x": 1, "x": 2);
entries["x"] = 7;
print entries["x"];
let flags = [true, false];
print flags[0];
print flags[1];
let numeric_keys = @(1: 10, 2: 20);
print numeric_keys[2];
let boolean_keys = @(true: 30, false: 40);
print boolean_keys[true];
let string_values = @("first": "uno", "second": "dos");
print string_values["second"];
let boolean_values = @("on": true, "off": false);
print boolean_values["on"];
"#,
    );
}


fn run_with_stdin(command: &str, source: &PathBuf, directory: &PathBuf, input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg(command)
        .arg(source)
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn HackLang with controlled stdin");
    let mut stdin = child.stdin.take().expect("stdin pipe");
    stdin.write_all(input).expect("write fixture stdin");
    drop(stdin);
    child.wait_with_output().expect("wait for HackLang process")
}

fn run_with_fs_permission(command: &str, source: &PathBuf, directory: &PathBuf) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg(command)
        .arg(source)
        .current_dir(directory)
        .env("HACKLANG_ALLOW_FS", "1")
        .output()
        .expect("run HackLang with explicit filesystem permission")
}

#[test]
fn module_stdin_crlf_and_empty_line_match_interpreter() {
    let (directory, source) = fixture(
        "module_stdin_parity",
        "print io_read_line(); print io_read_line();",
    );
    let input = "línea UTF-8\r\n\n".as_bytes();
    let interpreter = run_with_stdin("run", &source, &directory, input);
    let cranelift = run_with_stdin("cranelift-run", &source, &directory, input);
    assert!(interpreter.status.success(), "interpreter stderr: {}", String::from_utf8_lossy(&interpreter.stderr));
    assert!(cranelift.status.success(), "Cranelift stderr: {}", String::from_utf8_lossy(&cranelift.stderr));
    let expected = interpreter_program_output(&interpreter);
    assert_eq!(String::from_utf8_lossy(&cranelift.stdout), expected);
    assert_eq!(expected, "línea UTF-8\n\n");
    fs::remove_dir_all(directory).expect("remove stdin parity fixture");
}

#[test]
fn module_filesystem_write_read_match_interpreter() {
    let source_text = "let ok = fs_write(\"data.txt\", \"contenido UTF-8 ñ\"); print fs_read(\"data.txt\");";
    let (interpreter_dir, interpreter_source) = fixture("module_fs_parity_interpreter", source_text);
    let (cranelift_dir, cranelift_source) = fixture("module_fs_parity_cranelift", source_text);
    let interpreter = run_with_fs_permission("run", &interpreter_source, &interpreter_dir);
    let cranelift = run_with_fs_permission("cranelift-run", &cranelift_source, &cranelift_dir);
    assert!(interpreter.status.success(), "interpreter stderr: {}", String::from_utf8_lossy(&interpreter.stderr));
    assert!(cranelift.status.success(), "Cranelift stderr: {}", String::from_utf8_lossy(&cranelift.stderr));
    let expected = interpreter_program_output(&interpreter);
    assert_eq!(String::from_utf8_lossy(&cranelift.stdout), expected);
    assert_eq!(expected, "contenido UTF-8 ñ\n");
    assert_eq!(fs::read_to_string(interpreter_dir.join("data.txt")).unwrap(), "contenido UTF-8 ñ");
    assert_eq!(fs::read_to_string(cranelift_dir.join("data.txt")).unwrap(), "contenido UTF-8 ñ");
    fs::remove_dir_all(interpreter_dir).expect("remove interpreter filesystem fixture");
    fs::remove_dir_all(cranelift_dir).expect("remove Cranelift filesystem fixture");
}

#[test]
fn denied_filesystem_access_fails_consistently_with_interpreter() {
    let (directory, source) = fixture(
        "denied_filesystem_access",
        r#"let contents = fs_read("/tmp/hacklang-parity-denied.txt");
print contents;
"#,
    );

    let interpreter = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("run")
        .arg(&source)
        .env_remove("HACKLANG_ALLOW_FS")
        .output()
        .expect("run interpreter filesystem-denial fixture");
    let cranelift = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("cranelift-run")
        .arg(&source)
        .env_remove("HACKLANG_ALLOW_FS")
        .output()
        .expect("run Cranelift filesystem-denial fixture");

    assert!(!interpreter.status.success(), "interpreter unexpectedly allowed filesystem access");
    assert!(!cranelift.status.success(), "Cranelift unexpectedly allowed filesystem access");

    let interpreter_error = String::from_utf8_lossy(&interpreter.stderr);
    let cranelift_error = String::from_utf8_lossy(&cranelift.stderr);
    assert!(
        interpreter_error.contains("filesystem deshabilitado"),
        "unexpected interpreter diagnostic: {interpreter_error}"
    );
    assert!(
        cranelift_error.contains("filesystem deshabilitado"),
        "unexpected Cranelift diagnostic: {cranelift_error}"
    );

    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn aggregate_function_parameters_match_interpreter() {
    assert_cranelift_matches_interpreter(
        "aggregate_function_parameters",
        r#"
let mutate_array = |values| (
    values[0] = 99;
    return values[0];
);
let mutate_map = |values| (
    values["x"] = 99;
    return values["x"];
);
let original_array = [1, 2];
let original_map = @("x": 1);
print mutate_array(original_array);
print original_array[0];
print mutate_map(original_map);
print original_map["x"];
let second_char = |value| value[1];
print second_char("aé🙂");
let read_flag = |values| values[1];
print read_flag([true, false]);
let read_label = |values| values["name"];
print read_label(@("name": "HackLang"));
"#,
    );
}


#[test]
fn missing_filesystem_path_fails_consistently_with_interpreter() {
    let (directory, source) = fixture(
        "missing_filesystem_path",
        "let contents = fs_read(\"missing.txt\"); print contents;",
    );
    let interpreter = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("run")
        .arg(&source)
        .current_dir(&directory)
        .env("HACKLANG_ALLOW_FS", "1")
        .output()
        .expect("run interpreter missing-file fixture");
    let cranelift = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("cranelift-run")
        .arg(&source)
        .current_dir(&directory)
        .env("HACKLANG_ALLOW_FS", "1")
        .output()
        .expect("run Cranelift missing-file fixture");

    assert!(!interpreter.status.success(), "interpreter unexpectedly read a missing file");
    assert!(!cranelift.status.success(), "Cranelift unexpectedly read a missing file");

    let interpreter_error = String::from_utf8_lossy(&interpreter.stderr);
    let cranelift_error = String::from_utf8_lossy(&cranelift.stderr);
    for error in [&*interpreter_error, &*cranelift_error] {
        assert!(error.contains("no se pudo abrir"), "unexpected filesystem diagnostic: {error}");
        assert!(error.contains("missing.txt"), "diagnostic omitted the failing path: {error}");
    }

    fs::remove_dir_all(directory).expect("remove missing-file fixture");
}


#[test]
fn aggregate_runtime_errors_keep_interpreter_error_classes() {
    for (name, source_text, expected) in [
        (
            "array_index_out_of_bounds",
            "let values = [1, 2]; print values[3];",
            "fuera de rango",
        ),
        (
            "map_key_missing",
            "let values = @(\"known\": 1); print values[\"missing\"];",
            "Clave no encontrada",
        ),
        (
            "array_index_invalid",
            "let values = [1, 2]; print values[0 - 1];",
            "entero no negativo",
        ),
    ] {
        let (directory, source) = fixture(name, source_text);
        let interpreter = run("run", &source);
        let cranelift = run("cranelift-run", &source);
        assert!(!interpreter.status.success(), "{name}: interpreter unexpectedly succeeded");
        assert!(!cranelift.status.success(), "{name}: Cranelift unexpectedly succeeded");

        let interpreter_error = String::from_utf8_lossy(&interpreter.stderr);
        let cranelift_error = String::from_utf8_lossy(&cranelift.stderr);
        assert!(
            interpreter_error.contains(expected),
            "{name}: unexpected interpreter diagnostic: {interpreter_error}"
        );
        assert!(
            cranelift_error.contains(expected),
            "{name}: unexpected Cranelift diagnostic: {cranelift_error}"
        );
        fs::remove_dir_all(directory).expect("remove aggregate error fixture");
    }
}

#[test]
fn stdin_eof_fails_consistently_with_interpreter() {
    let (directory, source) = fixture("stdin_eof_parity", "print io_read_line();");
    let interpreter = run_with_stdin("run", &source, &directory, b"");
    let cranelift = run_with_stdin("cranelift-run", &source, &directory, b"");

    assert!(!interpreter.status.success(), "interpreter unexpectedly accepted EOF");
    assert!(!cranelift.status.success(), "Cranelift unexpectedly accepted EOF");

    let interpreter_error = String::from_utf8_lossy(&interpreter.stderr);
    let cranelift_error = String::from_utf8_lossy(&cranelift.stderr);
    assert!(
        interpreter_error.contains("io_read_line(): fin de entrada (EOF)"),
        "unexpected interpreter EOF diagnostic: {interpreter_error}"
    );
    assert!(
        cranelift_error.contains("io_read_line(): fin de entrada (EOF)"),
        "unexpected Cranelift EOF diagnostic: {cranelift_error}"
    );

    fs::remove_dir_all(directory).expect("remove stdin EOF fixture");
}


#[test]
fn stdin_invalid_utf8_and_oversized_lines_match_interpreter() {
    let (directory, source) = fixture("stdin_invalid_input_parity", "print io_read_line();");

    let invalid_utf8 = run_with_stdin("run", &source, &directory, &[0xff, b'\n']);
    let invalid_utf8_native = run_with_stdin("cranelift-run", &source, &directory, &[0xff, b'\n']);
    let invalid_utf8_diagnostic = "io_read_line(): la entrada no es UTF-8 válida";
    assert!(!invalid_utf8.status.success(), "interpreter unexpectedly accepted invalid UTF-8");
    assert!(!invalid_utf8_native.status.success(), "Cranelift unexpectedly accepted invalid UTF-8");
    assert!(
        String::from_utf8_lossy(&invalid_utf8.stderr).contains(invalid_utf8_diagnostic),
        "unexpected interpreter UTF-8 diagnostic: {}",
        String::from_utf8_lossy(&invalid_utf8.stderr)
    );
    assert!(
        String::from_utf8_lossy(&invalid_utf8_native.stderr).contains(invalid_utf8_diagnostic),
        "unexpected Cranelift UTF-8 diagnostic: {}",
        String::from_utf8_lossy(&invalid_utf8_native.stderr)
    );

    let mut oversized = vec![b'x'; 65_537];
    oversized.push(b'\n');
    let oversized_interpreter = run_with_stdin("run", &source, &directory, &oversized);
    let oversized_native = run_with_stdin("cranelift-run", &source, &directory, &oversized);
    let oversized_diagnostic = "io_read_line(): la línea supera el límite de 65536 bytes";
    assert!(!oversized_interpreter.status.success(), "interpreter unexpectedly accepted an oversized line");
    assert!(!oversized_native.status.success(), "Cranelift unexpectedly accepted an oversized line");
    assert!(
        String::from_utf8_lossy(&oversized_interpreter.stderr).contains(oversized_diagnostic),
        "unexpected interpreter size diagnostic: {}",
        String::from_utf8_lossy(&oversized_interpreter.stderr)
    );
    assert!(
        String::from_utf8_lossy(&oversized_native.stderr).contains(oversized_diagnostic),
        "unexpected Cranelift size diagnostic: {}",
        String::from_utf8_lossy(&oversized_native.stderr)
    );

    fs::remove_dir_all(directory).expect("remove invalid-input fixture");
}
