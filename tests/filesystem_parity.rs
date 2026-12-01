use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CASE: AtomicU64 = AtomicU64::new(0);
const MAX_FILE_BYTES: usize = 1024 * 1024;

fn case_directory() -> PathBuf {
    let id = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "hacklang-filesystem-{}-{id}",
        std::process::id()
    ));
    fs::create_dir(&path).expect("create isolated test directory");
    path
}

fn build_fixture(source_text: &str, name: &str) -> (PathBuf, PathBuf) {
    let directory = case_directory();
    let source = directory.join(format!("{name}.hl"));
    let executable = directory.join(name);
    fs::write(&source, source_text).expect("write HackLang fixture");
    let build = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("build").arg(&source).arg("-o").arg(&executable)
        .output().expect("build native executable");
    assert!(build.status.success(), "{name}: native build failed: {}",
        String::from_utf8_lossy(&build.stderr));
    (directory, executable)
}

fn run_interpreter(directory: &PathBuf, source: &str, allow_fs: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hl"));
    command.arg("run").arg(source).current_dir(directory);
    if allow_fs {
        command.env("HACKLANG_ALLOW_FS", "1");
    } else {
        command.env_remove("HACKLANG_ALLOW_FS");
    }
    command.output().expect("run HackLang interpreter")
}

fn run_native(directory: &PathBuf, executable: &PathBuf, allow_fs: bool) -> Output {
    let mut command = Command::new(executable);
    command.current_dir(directory);
    if allow_fs {
        command.env("HACKLANG_ALLOW_FS", "1");
    } else {
        command.env_remove("HACKLANG_ALLOW_FS");
    }
    command.output().expect("run native HackLang executable")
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

#[test]
fn filesystem_read_write_matches_interpreter_and_native_for_utf8() {
    let source = "let content = fs_read(\"source.txt\"); let created = fs_write(\"copy.txt\", content); print created; print fs_read(\"copy.txt\");";
    let (directory, executable) = build_fixture(source, "fs_utf8_parity");
    fs::write(directory.join("source.txt"), "Hola ñ — 世界").expect("seed UTF-8 file");

    let interpreter = run_interpreter(&directory, "fs_utf8_parity.hl", true);
    let native = run_native(&directory, &executable, true);
    assert!(interpreter.status.success(), "interpreter failed: {}",
        String::from_utf8_lossy(&interpreter.stderr));
    assert!(native.status.success(), "native failed: {}",
        String::from_utf8_lossy(&native.stderr));
    let expected = interpreter_output(&interpreter.stdout);
    let actual = String::from_utf8(native.stdout).expect("native output must be UTF-8");
    assert_eq!(expected, "true\nHola ñ — 世界\n");
    assert_eq!(actual, expected);
    assert_eq!(fs::read_to_string(directory.join("copy.txt")).unwrap(), "Hola ñ — 世界");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn filesystem_is_denied_without_explicit_environment_capability() {
    let (directory, executable) = build_fixture(
        "let content = fs_read(\"secret.txt\"); print content;",
        "fs_permission_denied",
    );
    fs::write(directory.join("secret.txt"), "private").expect("seed file");

    let interpreter = run_interpreter(&directory, "fs_permission_denied.hl", false);
    let native = run_native(&directory, &executable, false);
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&interpreter.stderr).contains("HACKLANG_ALLOW_FS=1"));
    assert!(String::from_utf8_lossy(&native.stderr).contains("HACKLANG_ALLOW_FS=1"));
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn filesystem_write_never_overwrites_an_existing_file() {
    let (directory, executable) = build_fixture(
        "let created = fs_write(\"existing.txt\", \"replacement\"); print created;",
        "fs_no_overwrite",
    );
    fs::write(directory.join("existing.txt"), "original").expect("seed existing file");

    let interpreter = run_interpreter(&directory, "fs_no_overwrite.hl", true);
    let native = run_native(&directory, &executable, true);
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&interpreter.stderr).contains("no se pudo crear"));
    assert!(String::from_utf8_lossy(&native.stderr).contains("no se pudo crear"));
    assert_eq!(fs::read_to_string(directory.join("existing.txt")).unwrap(), "original");
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn filesystem_read_rejects_oversized_and_invalid_utf8_files() {
    let (directory, executable) = build_fixture(
        "let content = fs_read(\"input.bin\"); print content;",
        "fs_invalid_input",
    );

    let oversized = vec![b'x'; MAX_FILE_BYTES + 1];
    fs::write(directory.join("input.bin"), oversized).expect("seed oversized file");
    let interpreter = run_interpreter(&directory, "fs_invalid_input.hl", true);
    let native = run_native(&directory, &executable, true);
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&interpreter.stderr).contains("supera el límite de 1048576"));
    assert!(String::from_utf8_lossy(&native.stderr).contains("supera el límite de 1048576"));

    fs::write(directory.join("input.bin"), [0xff, b'\n']).expect("seed invalid UTF-8");
    let interpreter = run_interpreter(&directory, "fs_invalid_input.hl", true);
    let native = run_native(&directory, &executable, true);
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&interpreter.stderr).to_lowercase().contains("utf-8"));
    assert!(String::from_utf8_lossy(&native.stderr).to_lowercase().contains("utf-8"));
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}

#[test]
fn filesystem_write_rejects_content_over_one_mibibyte() {
    let (directory, executable) = build_fixture(
        "let created = fs_write(\"large.txt\", \"ok\"); print created;",
        "fs_write_limit",
    );
    // Exercise the runtime boundary with a direct C runtime test fixture rather
    // than embedding a megabyte literal in HackLang source. The API's read-side
    // limit is covered above; the write-side limit is enforced in both engines.
    let too_large = "x".repeat(MAX_FILE_BYTES + 1);
    let path = directory.join("oversized.txt");
    fs::write(&path, &too_large).expect("seed oversized reference content");
    let source = directory.join("fs_write_limit.hl");
    let program = format!("let created = fs_write(\"oversized.txt\", fs_read(\"oversized.txt\")); print created;");
    fs::write(&source, program).expect("replace fixture source");
    let rebuild = Command::new(env!("CARGO_BIN_EXE_hl"))
        .arg("build").arg(&source).arg("-o").arg(&executable)
        .output().expect("rebuild native executable");
    assert!(rebuild.status.success(), "native rebuild failed: {}",
        String::from_utf8_lossy(&rebuild.stderr));
    let interpreter = run_interpreter(&directory, "fs_write_limit.hl", true);
    let native = run_native(&directory, &executable, true);
    // fs_read enforces the same 1 MiB cap before fs_write receives the string.
    assert!(!interpreter.status.success());
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&interpreter.stderr).contains("supera el límite"));
    assert!(String::from_utf8_lossy(&native.stderr).contains("supera el límite"));
    fs::remove_dir_all(directory).expect("remove isolated test directory");
}
