use std::{
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

fn fixture(source: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let id = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!("hacklang-cranelift-cli-{}-{id}", std::process::id()));
    std::fs::create_dir(&directory).expect("create isolated CLI fixture");
    let source_path = directory.join("program.hl");
    std::fs::write(&source_path, source).expect("write HackLang source");
    (directory, source_path)
}

fn hl() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hl"))
}

#[test]
fn runs_generated_native_code_and_prints_without_the_c_backend() {
    let (directory, source) = fixture("print 6 * 7;");
    let output = hl().arg("cranelift-run").arg(&source).output().expect("run Cranelift CLI");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, b"42\n");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn native_builtin_reads_stdin_using_the_shared_utf8_contract() {
    let (directory, source) = fixture("print io_read_line();");
    let mut child = hl()
        .arg("cranelift-run")
        .arg(&source)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn Cranelift CLI");
    child.stdin.take().unwrap().write_all("línea nativa\r\n".as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, "línea nativa\n".as_bytes());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn native_filesystem_builtins_reuse_permission_and_utf8_contract() {
    let (directory, source) = fixture("");
    let data = directory.join("data.txt").to_string_lossy().into_owned();
    std::fs::write(&source, format!(
        "let ok = fs_write(\"{data}\", \"contenido UTF-8 ñ\"); print fs_read(\"{data}\");"
    )).unwrap();
    let output = hl().arg("cranelift-run").arg(&source).env("HACKLANG_ALLOW_FS", "1")
        .output().expect("run filesystem builtin program");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, "contenido UTF-8 ñ\n".as_bytes());
    assert_eq!(std::fs::read_to_string(&data).unwrap(), "contenido UTF-8 ñ");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn native_filesystem_builtin_is_denied_without_explicit_permission() {
    let (directory, source) = fixture("let data = fs_read(\"/tmp/not-authorized.txt\");");
    let output = hl().arg("cranelift-run").arg(&source).env_remove("HACKLANG_ALLOW_FS")
        .output().expect("run denied filesystem builtin");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("filesystem deshabilitado"));
    std::fs::remove_dir_all(directory).unwrap();
}
