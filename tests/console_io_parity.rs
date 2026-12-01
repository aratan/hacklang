use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

fn case_directory() -> PathBuf {
    let id = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "hacklang-console-io-{}-{id}",
        std::process::id()
    ));
    fs::create_dir(&path).expect("create isolated test directory");
    path
}

fn run_with_input(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn HackLang process");
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(input).expect("write test stdin");
    drop(stdin); // Close the pipe so a final line without LF is observable as EOF.
    child.wait_with_output().expect("wait for HackLang process")
}

fn interpreter_output(stdout: &[u8]) -> String {
    let output = String::from_utf8(stdout.to_vec()).expect("interpreter output must be UTF-8");
    let start_marker = "--- Ejecutando código Hacklang ---\n";
    let end_marker = "--------------------------------\nPrograma finalizado sin errores.\n";
    let start = output.find(start_marker).expect("interpreter start marker") + start_marker.len();
    let end = output[start..].find(end_marker)
        .map(|offset| start + offset).expect("interpreter completion marker");
    output[start..end].to_string()
}

fn build_fixture(source_text: &str, name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let directory = case_directory();
    let source = directory.join(format!("{name}.hl"));
    let executable = directory.join(name);
    fs::write(&source, source_text).expect("write HackLang fixture");
    let build = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("build").arg(&source).arg("-o").arg(&executable)
        .output().expect("build native executable");
    assert!(build.status.success(), "{name}: native build failed: {}",
        String::from_utf8_lossy(&build.stderr));
    (directory, source, executable)
}

#[test]
fn console_input_matches_interpreter_and_native_for_utf8_crlf_and_empty_lines() {
    let (directory, source, executable) = build_fixture(
        "let first = io_read_line(); print first; let second = io_read_line(); print second;",
        "console_utf8_crlf",
    );
    let input = "hola ñ\r\nsegunda\n".as_bytes();
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), input,
    );
    assert!(interpreter.status.success(), "interpreter failed: {}",
        String::from_utf8_lossy(&interpreter.stderr));
    let native = run_with_input(&mut Command::new(&executable), input);
    assert!(native.status.success(), "native executable failed: {}",
        String::from_utf8_lossy(&native.stderr));
    let expected = interpreter_output(&interpreter.stdout);
    let actual = String::from_utf8(native.stdout).expect("native output must be UTF-8");
    assert_eq!(expected, "hola ñ\nsegunda\n");
    assert_eq!(actual, expected);
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn console_input_preserves_an_empty_line() {
    let (directory, source, executable) = build_fixture(
        "let line = io_read_line(); print line;", "console_empty_line",
    );
    let input = b"\n";
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), input,
    );
    let native = run_with_input(&mut Command::new(&executable), input);
    assert!(interpreter.status.success(), "interpreter failed: {}",
        String::from_utf8_lossy(&interpreter.stderr));
    assert!(native.status.success(), "native failed: {}",
        String::from_utf8_lossy(&native.stderr));
    assert_eq!(interpreter_output(&interpreter.stdout), "\n");
    assert_eq!(String::from_utf8(native.stdout).unwrap(), "\n");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn console_input_accepts_a_final_line_without_newline() {
    let (directory, source, executable) = build_fixture(
        "let line = io_read_line(); print line;", "console_final_line",
    );
    let input = b"final";
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), input,
    );
    let native = run_with_input(&mut Command::new(&executable), input);
    assert!(interpreter.status.success(), "interpreter failed: {}",
        String::from_utf8_lossy(&interpreter.stderr));
    assert!(native.status.success(), "native failed: {}",
        String::from_utf8_lossy(&native.stderr));
    assert_eq!(interpreter_output(&interpreter.stdout), "final\n");
    assert_eq!(String::from_utf8(native.stdout).unwrap(), "final\n");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn console_input_accepts_exact_limit_with_crlf() {
    let (directory, source, executable) = build_fixture(
        "let line = io_read_line(); print len(line);", "console_exact_limit",
    );
    let mut input = vec![b'x'; 64 * 1024];
    input.extend_from_slice(b"\r\n");
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), &input,
    );
    let native = run_with_input(&mut Command::new(&executable), &input);
    assert!(interpreter.status.success(), "interpreter failed: {}",
        String::from_utf8_lossy(&interpreter.stderr));
    assert!(native.status.success(), "native failed: {}",
        String::from_utf8_lossy(&native.stderr));
    assert_eq!(interpreter_output(&interpreter.stdout), "65536\n");
    assert_eq!(String::from_utf8(native.stdout).unwrap(), "65536\n");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn console_input_reports_eof_consistently() {
    let (directory, source, executable) = build_fixture(
        "let line = io_read_line(); print line;", "console_eof",
    );
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), b"",
    );
    let native = run_with_input(&mut Command::new(&executable), b"");
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    let interpreter_error = String::from_utf8_lossy(&interpreter.stderr).to_lowercase();
    let native_error = String::from_utf8_lossy(&native.stderr).to_lowercase();
    assert!(interpreter_error.contains("fin de entrada (eof)"), "{interpreter_error}");
    assert!(native_error.contains("fin de entrada (eof)"), "{native_error}");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn console_input_rejects_lines_over_the_shared_limit() {
    let (directory, source, executable) = build_fixture(
        "let line = io_read_line(); print line;", "console_line_limit",
    );
    let input = vec![b'x'; 64 * 1024 + 1];
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), &input,
    );
    let native = run_with_input(&mut Command::new(&executable), &input);
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    let interpreter_error = String::from_utf8_lossy(&interpreter.stderr).to_lowercase();
    let native_error = String::from_utf8_lossy(&native.stderr).to_lowercase();
    assert!(interpreter_error.contains("supera el límite de 65536 bytes"), "{interpreter_error}");
    assert!(native_error.contains("supera el límite de 65536 bytes"), "{native_error}");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn console_input_rejects_invalid_utf8_consistently() {
    let (directory, source, executable) = build_fixture(
        "let line = io_read_line(); print line;", "console_invalid_utf8",
    );
    let input = [0xff, b'\n'];
    let interpreter = run_with_input(
        Command::new(env!("CARGO_BIN_EXE_hl")).arg("run").arg(&source), &input,
    );
    let native = run_with_input(&mut Command::new(&executable), &input);
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&interpreter.stderr).to_lowercase().contains("utf-8"));
    assert!(String::from_utf8_lossy(&native.stderr).to_lowercase().contains("utf-8"));
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}
