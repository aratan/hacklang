use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{Read, Write},
};

pub const MAX_FS_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_FS_PATH_BYTES: usize = 4096;

#[derive(Debug)]
pub enum FsError {
    Disabled(&'static str),
    InvalidPath(&'static str),
    TooLarge(&'static str),
    InvalidUtf8(String),
    Open { operation: &'static str, path: String, source: std::io::Error },
    Read { operation: &'static str, path: String, source: std::io::Error },
    Create { operation: &'static str, path: String, source: std::io::Error },
    Write { operation: &'static str, path: String, source: std::io::Error },
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled(operation) => write!(f, "{operation}: filesystem deshabilitado; concede permiso con HACKLANG_ALLOW_FS=1"),
            Self::InvalidPath(operation) => write!(f, "{operation}: ruta vacía, demasiado larga o con NUL"),
            Self::TooLarge(operation) if *operation == "fs_read()" => write!(f, "fs_read(): el fichero supera el límite de {} bytes", MAX_FS_FILE_BYTES),
            Self::TooLarge(operation) => write!(f, "{operation}: el contenido supera el límite de {} bytes", MAX_FS_FILE_BYTES),
            Self::InvalidUtf8(path) => write!(f, "fs_read(): '{}' no contiene UTF-8 válido", path),
            Self::Open { operation, path, source } => write!(f, "{operation}: no se pudo abrir '{}': {source}", path),
            Self::Read { operation, path, source } => write!(f, "{operation}: error leyendo '{}': {source}", path),
            Self::Create { operation, path, source } => write!(f, "{operation}: no se pudo crear '{}': {source}", path),
            Self::Write { operation, path, source } => write!(f, "{operation}: error escribiendo '{}': {source}; puede quedar un archivo parcial", path),
        }
    }
}

pub(crate) fn filesystem_permission_granted() -> bool {
    std::env::var("HACKLANG_ALLOW_FS").ok().as_deref() == Some("1")
}

fn check_permission(operation: &'static str, allowed: bool) -> Result<(), FsError> {
    if allowed { Ok(()) } else { Err(FsError::Disabled(operation)) }
}

fn check_path(path: &str, operation: &'static str) -> Result<(), FsError> {
    if path.is_empty() || path.len() > MAX_FS_PATH_BYTES || path.as_bytes().contains(&0) {
        Err(FsError::InvalidPath(operation))
    } else {
        Ok(())
    }
}

/// Read a UTF-8 file using the shared interpreter/runtime permission and size contract.
pub fn read_file(path: &str) -> Result<String, FsError> {
    read_file_with_permission(path, filesystem_permission_granted())
}

pub(crate) fn read_file_with_permission(path: &str, allowed: bool) -> Result<String, FsError> {
    check_permission("fs_read()", allowed)?;
    check_path(path, "fs_read()")?;
    let file = File::open(path).map_err(|source| FsError::Open {
        operation: "fs_read()", path: path.to_string(), source,
    })?;
    let mut bytes = Vec::new();
    file.take((MAX_FS_FILE_BYTES + 1) as u64).read_to_end(&mut bytes)
        .map_err(|source| FsError::Read { operation: "fs_read()", path: path.to_string(), source })?;
    if bytes.len() > MAX_FS_FILE_BYTES { return Err(FsError::TooLarge("fs_read()")); }
    String::from_utf8(bytes).map_err(|_| FsError::InvalidUtf8(path.to_string()))
}

/// Create a new file exclusively. Existing files are never overwritten.
pub fn write_file_exclusive(path: &str, content: &str) -> Result<(), FsError> {
    write_file_exclusive_with_permission(path, content, filesystem_permission_granted())
}

pub(crate) fn write_file_exclusive_with_permission(path: &str, content: &str, allowed: bool) -> Result<(), FsError> {
    check_permission("fs_write()", allowed)?;
    check_path(path, "fs_write()")?;
    if content.len() > MAX_FS_FILE_BYTES { return Err(FsError::TooLarge("fs_write()")); }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)
        .map_err(|source| FsError::Create { operation: "fs_write()", path: path.to_string(), source })?;
    if let Err(source) = file.write_all(content.as_bytes()).and_then(|_| file.flush()) {
        drop(file);
        return Err(FsError::Write { operation: "fs_write()", path: path.to_string(), source });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

    fn isolated_path() -> (std::path::PathBuf, String) {
        let id = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!("hacklang-shared-fs-{}-{id}", std::process::id()));
        std::fs::create_dir(&directory).expect("create isolated filesystem directory");
        let path = directory.join("value.txt").to_string_lossy().into_owned();
        (directory, path)
    }

    #[test]
    fn shared_filesystem_contract_reads_utf8_and_never_overwrites() {
        let (directory, path) = isolated_path();
        write_file_exclusive_with_permission(&path, "Hola ñ — 世界", true).unwrap();
        assert_eq!(read_file_with_permission(&path, true).unwrap(), "Hola ñ — 世界");
        assert!(matches!(
            write_file_exclusive_with_permission(&path, "replacement", true),
            Err(FsError::Create { .. })
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Hola ñ — 世界");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn shared_filesystem_contract_enforces_permission_path_and_size_limits() {
        let (_, path) = isolated_path();
        assert!(matches!(read_file_with_permission(&path, false), Err(FsError::Disabled("fs_read()"))));
        assert!(matches!(write_file_exclusive_with_permission(&path, "x", false), Err(FsError::Disabled("fs_write()"))));
        assert!(matches!(check_path("", "fs_read()"), Err(FsError::InvalidPath(_))));
        assert!(matches!(check_path("bad\0path", "fs_read()"), Err(FsError::InvalidPath(_))));
        let oversized = "x".repeat(MAX_FS_FILE_BYTES + 1);
        assert!(matches!(write_file_exclusive_with_permission(&path, &oversized, true), Err(FsError::TooLarge("fs_write()"))));
        let _ = std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap());
    }
}
