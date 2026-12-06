use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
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
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn module_control_flow_matches_interpreter() {
    assert_cranelift_matches_interpreter(
        "module_control_flow",
        r#"
let index = 0;
let total = 0;
while (index < 8) (
    index = index + 1;
    if (index < 4) (continue;)
    if (index > 6) (break;)
    total = total + index;
)
if (total > 10) (
    print total;
) else (
    print 0;
)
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
"#,
    );
}


#[test]
fn denied_filesystem_access_fails_consistently_with_interpreter() {
    let (directory, source) = fixture(
        "denied_filesystem_access",
        "let contents = fs_read(\\\"/tmp/hacklang-parity-denied.txt\\\");\\nprint contents;\\n",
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
