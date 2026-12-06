//! C-compatible value ABI for the experimental Cranelift runtime.
//! Number and Bool are immediate scalars; String, Array and Map use context-local
//! handles owned by `HlCraneliftContext`. This ABI does not define closure handles,
//! garbage collection, or ownership/escape-analysis semantics.

use core::mem::{align_of, offset_of, size_of};

pub const HL_VALUE_NUMBER: u32 = 1;
pub const HL_VALUE_BOOL: u32 = 2;
pub const HL_VALUE_STRING: u32 = 3;
pub const HL_VALUE_ARRAY: u32 = 4;
pub const HL_VALUE_MAP: u32 = 5;
pub const HL_RUNTIME_OK: i32 = 0;
pub const HL_RUNTIME_NULL_POINTER: i32 = 1;
pub const HL_RUNTIME_UNSUPPORTED_TAG: i32 = 2;
pub const HL_RUNTIME_MALFORMED_VALUE: i32 = 3;
pub const HL_RUNTIME_DIVISION_BY_ZERO: i32 = 4;
pub const HL_RUNTIME_OUT_OF_MEMORY: i32 = 5;
pub const HL_RUNTIME_INVALID_LIMIT: i32 = 6;
pub const HL_RUNTIME_RESOURCE_LIMIT: i32 = 7;
pub const HL_RUNTIME_BUFFER_TOO_SMALL: i32 = 8;
pub const HL_RUNTIME_INVALID_UTF8: i32 = 9;
pub const HL_RUNTIME_INVALID_INDEX: i32 = 10;
pub const HL_RUNTIME_OUT_OF_BOUNDS: i32 = 11;
pub const HL_RUNTIME_KEY_NOT_FOUND: i32 = 12;
pub const HL_RUNTIME_END_OF_INPUT: i32 = 13;
pub const HL_RUNTIME_IO_ERROR: i32 = 14;
pub const HL_RUNTIME_PERMISSION_DENIED: i32 = 15;
pub const HL_RUNTIME_INVALID_PATH: i32 = 16;

/// C-compatible scalar. Number payloads are IEEE-754 f64 bits; Bool is 0 or 1.
/// Reserved flags must be zero.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlCraneliftValue {
    pub tag: u32,
    pub flags: u32,
    pub payload: u64,
}

/// C-compatible map entry; maps preserve insertion order and duplicate keys.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlCraneliftMapEntry {
    pub key: HlCraneliftValue,
    pub value: HlCraneliftValue,
}

impl HlCraneliftValue {
    pub const fn number(value: f64) -> Self {
        Self { tag: HL_VALUE_NUMBER, flags: 0, payload: value.to_bits() }
    }

    pub const fn boolean(value: bool) -> Self {
        Self { tag: HL_VALUE_BOOL, flags: 0, payload: value as u64 }
    }

    pub fn as_number(self) -> Option<f64> {
        (self.tag == HL_VALUE_NUMBER && self.flags == 0)
            .then(|| f64::from_bits(self.payload))
    }

    pub fn as_bool(self) -> Option<bool> {
        if self.tag != HL_VALUE_BOOL || self.flags != 0 || self.payload > 1 {
            return None;
        }
        Some(self.payload == 1)
    }
}

fn read_scalar(value: &HlCraneliftValue) -> Result<(), i32> {
    if value.flags != 0 {
        return Err(HL_RUNTIME_MALFORMED_VALUE);
    }
    match value.tag {
        HL_VALUE_NUMBER => Ok(()),
        HL_VALUE_BOOL if value.payload <= 1 => Ok(()),
        HL_VALUE_BOOL => Err(HL_RUNTIME_MALFORMED_VALUE),
        _ => Err(HL_RUNTIME_UNSUPPORTED_TAG),
    }
}

/// Matches Evaluator::as_bool for Number and Bool. NaN is truthy.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_value_truthy(
    value: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if value.is_null() || out_bool.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid readable/writable slots.
    let value = unsafe { *value };
    if let Err(status) = read_scalar(&value) {
        return status;
    }
    let result = match value.tag {
        HL_VALUE_NUMBER => f64::from_bits(value.payload) != 0.0,
        HL_VALUE_BOOL => value.payload == 1,
        _ => return HL_RUNTIME_UNSUPPORTED_TAG,
    };
    unsafe { *out_bool = u8::from(result) };
    HL_RUNTIME_OK
}

/// Number/Bool equality follows the interpreter's derived Value equality.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_value_equal(
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if left.is_null() || right.is_null() || out_bool.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid slots.
    let left = unsafe { *left };
    let right = unsafe { *right };
    if let Err(status) = read_scalar(&left) { return status; }
    if let Err(status) = read_scalar(&right) { return status; }
    let result = match (left.tag, right.tag) {
        (HL_VALUE_NUMBER, HL_VALUE_NUMBER) =>
            f64::from_bits(left.payload) == f64::from_bits(right.payload),
        (HL_VALUE_BOOL, HL_VALUE_BOOL) => left.payload == right.payload,
        _ => false,
    };
    unsafe { *out_bool = u8::from(result) };
    HL_RUNTIME_OK
}

fn number_binary(
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out: *mut HlCraneliftValue,
    operation: fn(f64, f64) -> f64,
) -> i32 {
    if left.is_null() || right.is_null() || out.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid slots.
    let left = unsafe { *left };
    let right = unsafe { *right };
    if left.tag != HL_VALUE_NUMBER || right.tag != HL_VALUE_NUMBER {
        return HL_RUNTIME_UNSUPPORTED_TAG;
    }
    if left.flags != 0 || right.flags != 0 {
        return HL_RUNTIME_MALFORMED_VALUE;
    }
    let result = HlCraneliftValue::number(
        operation(f64::from_bits(left.payload), f64::from_bits(right.payload))
    );
    unsafe { *out = result };
    HL_RUNTIME_OK
}

macro_rules! number_helper {
    ($name:ident, $operation:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(
            left: *const HlCraneliftValue,
            right: *const HlCraneliftValue,
            out: *mut HlCraneliftValue,
        ) -> i32 {
            number_binary(left, right, out, $operation)
        }
    };
}

number_helper!(hl_cranelift_number_add, |a, b| a + b);
number_helper!(hl_cranelift_number_sub, |a, b| a - b);
number_helper!(hl_cranelift_number_mul, |a, b| a * b);
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_number_div(
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out: *mut HlCraneliftValue,
) -> i32 {
    if left.is_null() || right.is_null() || out.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: null pointers were rejected; caller supplies valid slots.
    let left = unsafe { *left };
    let right = unsafe { *right };
    if left.tag != HL_VALUE_NUMBER || right.tag != HL_VALUE_NUMBER {
        return HL_RUNTIME_UNSUPPORTED_TAG;
    }
    if left.flags != 0 || right.flags != 0 {
        return HL_RUNTIME_MALFORMED_VALUE;
    }
    let denominator = f64::from_bits(right.payload);
    if denominator == 0.0 {
        return HL_RUNTIME_DIVISION_BY_ZERO;
    }
    let result = HlCraneliftValue::number(f64::from_bits(left.payload) / denominator);
    unsafe { *out = result };
    HL_RUNTIME_OK
}

/// Opaque per-execution context. Its layout is private to this runtime.
#[repr(C)]
pub struct HlCraneliftContext {
    max_eval_steps: u64,
    eval_steps: u64,
    max_heap_bytes: u64,
    heap_bytes: u64,
    strings: Vec<Vec<u8>>,
    arrays: Vec<Vec<HlCraneliftValue>>,
    maps: Vec<Vec<(HlCraneliftValue, HlCraneliftValue)>>,
    output: Vec<u8>,
    error_code: i32,
    error_len: usize,
    error_message: [u8; 128],
}

impl HlCraneliftContext {
    fn set_error(&mut self, code: i32, message: &[u8]) {
        self.error_message = [0; 128];
        self.error_len = message.len().min(self.error_message.len() - 1);
        self.error_message[..self.error_len].copy_from_slice(&message[..self.error_len]);
        self.error_code = code;
    }
}

/// Create a context with an instruction budget. The output pointer is written
/// only on success. A zero budget is rejected.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_create(
    max_eval_steps: u64,
    max_heap_bytes: u64,
    out_context: *mut *mut HlCraneliftContext,
) -> i32 {
    if out_context.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    if max_eval_steps == 0 || max_heap_bytes == 0 {
        return HL_RUNTIME_INVALID_LIMIT;
    }
    let layout = std::alloc::Layout::new::<HlCraneliftContext>();
    // SAFETY: layout is valid and non-zero; allocation is initialized below.
    let raw = unsafe { std::alloc::alloc(layout) };
    if raw.is_null() {
        return HL_RUNTIME_OUT_OF_MEMORY;
    }
    let context = raw.cast::<HlCraneliftContext>();
    // SAFETY: raw points to a suitably aligned allocation for this context.
    unsafe {
        context.write(HlCraneliftContext {
            max_eval_steps,
            eval_steps: 0,
            max_heap_bytes,
            heap_bytes: 0,
            strings: Vec::new(),
            arrays: Vec::new(),
            maps: Vec::new(),
            output: Vec::new(),
            error_code: HL_RUNTIME_OK,
            error_len: 0,
            error_message: [0; 128],
        });
        *out_context = context;
    }
    HL_RUNTIME_OK
}

/// Destroy a context created by hl_cranelift_context_create.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_destroy(context: *mut HlCraneliftContext) -> i32 {
    if context.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: caller must pass a live context returned by the create function,
    // exactly once. The allocation layout matches the create function.
    unsafe {
        core::ptr::drop_in_place(context);
        std::alloc::dealloc(context.cast::<u8>(), std::alloc::Layout::new::<HlCraneliftContext>());
    }
    HL_RUNTIME_OK
}

/// Consume one evaluation step or record a deterministic resource-limit error.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_consume_step(
    context: *mut HlCraneliftContext,
) -> i32 {
    if context.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: caller supplies a live, exclusively accessed context.
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK {
        return context.error_code;
    }
    if context.eval_steps >= context.max_eval_steps {
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"evaluation step budget exceeded");
        return HL_RUNTIME_RESOURCE_LIMIT;
    }
    context.eval_steps += 1;
    HL_RUNTIME_OK
}

/// Record a failure returned by a helper inside generated code.
///
/// Generated functions keep their scalar return ABI for this experimental phase;
/// this sticky context error lets the outer invocation observe failures without
/// confusing a fallback scalar with a successful result.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_record_error(
    context: *mut HlCraneliftContext,
    error_code: i32,
) -> i32 {
    if context.is_null() { return HL_RUNTIME_NULL_POINTER; }
    if error_code == HL_RUNTIME_OK { return HL_RUNTIME_OK; }
    let context = unsafe { &mut *context };
    if context.error_code == HL_RUNTIME_OK {
        let message: &[u8] = match error_code {
            HL_RUNTIME_DIVISION_BY_ZERO => b"Division by zero",
            HL_RUNTIME_INVALID_INDEX => "El índice debe ser un entero no negativo".as_bytes(),
            HL_RUNTIME_OUT_OF_BOUNDS => "Índice fuera de rango".as_bytes(),
            HL_RUNTIME_KEY_NOT_FOUND => "Clave no encontrada en mapa".as_bytes(),
            HL_RUNTIME_INVALID_UTF8 => "La entrada no es UTF-8 válida".as_bytes(),
            HL_RUNTIME_END_OF_INPUT => "io_read_line(): fin de entrada (EOF)".as_bytes(),
            HL_RUNTIME_PERMISSION_DENIED => "Acceso al filesystem denegado".as_bytes(),
            HL_RUNTIME_INVALID_PATH => "Ruta de filesystem no válida".as_bytes(),
            HL_RUNTIME_RESOURCE_LIMIT => "Límite de recursos del runtime excedido".as_bytes(),
            HL_RUNTIME_IO_ERROR => "Error de entrada/salida del runtime".as_bytes(),
            _ => b"runtime helper failed in generated function",
        };
        context.set_error(error_code, message);
    }
    context.error_code
}

/// Copy the last diagnostic into caller storage. On failure, output slots stay
/// unchanged. The buffer must have room for the bytes plus a trailing NUL.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_last_error(
    context: *const HlCraneliftContext,
    out_message: *mut u8,
    capacity: usize,
    out_length: *mut usize,
    out_error_code: *mut i32,
) -> i32 {
    if context.is_null() || out_length.is_null() || out_error_code.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    // SAFETY: caller supplies a live context and writable output slots.
    let context = unsafe { &*context };
    if out_message.is_null() || capacity < context.error_len + 1 {
        return HL_RUNTIME_BUFFER_TOO_SMALL;
    }
    // SAFETY: capacity was checked and context.error_len is bounded by the
    // fixed internal buffer; destination has capacity bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(context.error_message.as_ptr(), out_message, context.error_len);
        *out_message.add(context.error_len) = 0;
        *out_length = context.error_len;
        *out_error_code = context.error_code;
    }
    HL_RUNTIME_OK
}

fn io_read_line_with_reader<R: std::io::BufRead>(
    context: &mut HlCraneliftContext,
    reader: &mut R,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if out_value.is_null() { return HL_RUNTIME_NULL_POINTER; }
    match crate::stdlib_io::read_line(reader) {
        Ok(line) => {
            let context_ptr = context as *mut HlCraneliftContext;
            let bytes = line.as_bytes();
            let mut value = HlCraneliftValue::boolean(false);
            let status = hl_cranelift_string_new(context_ptr, bytes.as_ptr(), bytes.len(), &mut value);
            if status == HL_RUNTIME_OK {
                unsafe { out_value.write(value); }
            }
            status
        }
        Err(crate::stdlib_io::ReadLineError::Eof) => {
            context.set_error(HL_RUNTIME_END_OF_INPUT, b"io_read_line(): fin de entrada (EOF)");
            HL_RUNTIME_END_OF_INPUT
        }
        Err(crate::stdlib_io::ReadLineError::TooLong) => {
            context.set_error(HL_RUNTIME_RESOURCE_LIMIT, format!("io_read_line(): la línea supera el límite de {} bytes", crate::stdlib_io::MAX_INPUT_LINE_BYTES).as_bytes());
            HL_RUNTIME_RESOURCE_LIMIT
        }
        Err(crate::stdlib_io::ReadLineError::InvalidUtf8) => {
            context.set_error(HL_RUNTIME_INVALID_UTF8, "io_read_line(): la entrada no es UTF-8 válida".as_bytes());
            HL_RUNTIME_INVALID_UTF8
        }
        Err(crate::stdlib_io::ReadLineError::Io(_)) => {
            context.set_error(HL_RUNTIME_IO_ERROR, b"io_read_line(): error de lectura en stdin");
            HL_RUNTIME_IO_ERROR
        }
    }
}

/// Read one UTF-8 line from stdin into a context-owned string handle.
/// LF/CRLF, final unterminated lines, EOF and the 64 KiB limit share the
/// interpreter's implementation in stdlib_io.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_io_read_line(
    context: *mut HlCraneliftContext,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || out_value.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    io_read_line_with_reader(context, &mut input, out_value)
}

fn fs_error_status(error: &crate::stdlib_fs::FsError) -> i32 {
    match error {
        crate::stdlib_fs::FsError::Disabled(_) => HL_RUNTIME_PERMISSION_DENIED,
        crate::stdlib_fs::FsError::InvalidPath(_) => HL_RUNTIME_INVALID_PATH,
        crate::stdlib_fs::FsError::TooLarge(_) => HL_RUNTIME_RESOURCE_LIMIT,
        crate::stdlib_fs::FsError::InvalidUtf8(_) => HL_RUNTIME_INVALID_UTF8,
        crate::stdlib_fs::FsError::Open { .. } |
        crate::stdlib_fs::FsError::Read { .. } |
        crate::stdlib_fs::FsError::Create { .. } |
        crate::stdlib_fs::FsError::Write { .. } => HL_RUNTIME_IO_ERROR,
    }
}

fn fs_record_error(context: &mut HlCraneliftContext, error: crate::stdlib_fs::FsError) -> i32 {
    let status = fs_error_status(&error);
    let message = error.to_string();
    context.set_error(status, message.as_bytes());
    status
}

fn runtime_string<'a>(context: &'a HlCraneliftContext, value: &HlCraneliftValue) -> Result<&'a str, i32> {
    let bytes = string_bytes(context, value)?;
    core::str::from_utf8(bytes).map_err(|_| HL_RUNTIME_INVALID_UTF8)
}

fn fs_read_with_permission(
    context: &mut HlCraneliftContext,
    path_value: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
    allowed: bool,
) -> i32 {
    if path_value.is_null() || out_value.is_null() { return HL_RUNTIME_NULL_POINTER; }
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let path_value = unsafe { *path_value };
    let path = match runtime_string(context, &path_value) {
        Ok(path) => path.to_string(),
        Err(status) => return status,
    };
    let content = match crate::stdlib_fs::read_file_with_permission(&path, allowed) {
        Ok(content) => content,
        Err(error) => return fs_record_error(context, error),
    };
    let context_ptr = context as *mut HlCraneliftContext;
    let bytes = content.as_bytes();
    let mut value = HlCraneliftValue::boolean(false);
    let status = hl_cranelift_string_new(context_ptr, bytes.as_ptr(), bytes.len(), &mut value);
    if status == HL_RUNTIME_OK { unsafe { out_value.write(value); } }
    status
}

fn fs_write_with_permission(
    context: &mut HlCraneliftContext,
    path_value: *const HlCraneliftValue,
    content_value: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
    allowed: bool,
) -> i32 {
    if path_value.is_null() || content_value.is_null() || out_value.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let path_value = unsafe { *path_value };
    let content_value = unsafe { *content_value };
    let path = match runtime_string(context, &path_value) {
        Ok(path) => path.to_string(),
        Err(status) => return status,
    };
    let content = match runtime_string(context, &content_value) {
        Ok(content) => content.to_string(),
        Err(status) => return status,
    };
    if let Err(error) = crate::stdlib_fs::write_file_exclusive_with_permission(&path, &content, allowed) {
        return fs_record_error(context, error);
    }
    unsafe { out_value.write(HlCraneliftValue::boolean(true)); }
    HL_RUNTIME_OK
}

/// Read a UTF-8 file using the same permission, path and size contract as the
/// interpreter. Filesystem access remains disabled unless HACKLANG_ALLOW_FS=1.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_fs_read(
    context: *mut HlCraneliftContext,
    path_value: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    fs_read_with_permission(
        context, path_value, out_value,
        crate::stdlib_fs::filesystem_permission_granted()
    )
}

/// Create a file exclusively. Existing files are never overwritten.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_fs_write(
    context: *mut HlCraneliftContext,
    path_value: *const HlCraneliftValue,
    content_value: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    fs_write_with_permission(
        context, path_value, content_value, out_value,
        crate::stdlib_fs::filesystem_permission_granted()
    )
}

/// Maximum accumulated output per execution context (1 MiB).
pub const HL_RUNTIME_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

fn append_debug_value(context: &HlCraneliftContext, value: HlCraneliftValue, depth: usize, output: &mut String) -> Result<(), i32> {
    use core::fmt::Write as _;
    if depth > 256 { return Err(HL_RUNTIME_RESOURCE_LIMIT); }
    match value.tag {
        HL_VALUE_NUMBER if value.flags == 0 => write!(output, "Number({:?})", f64::from_bits(value.payload)).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?,
        HL_VALUE_BOOL if value.flags == 0 && value.payload <= 1 => write!(output, "Bool({})", value.payload == 1).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?,
        HL_VALUE_STRING => {
            let bytes = string_bytes(context, &value)?;
            let text = core::str::from_utf8(bytes).map_err(|_| HL_RUNTIME_INVALID_UTF8)?;
            write!(output, "String({:?})", text).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
        }
        HL_VALUE_ARRAY => {
            if value.flags != 0 || value.payload == 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
            let index = usize::try_from(value.payload - 1).map_err(|_| HL_RUNTIME_MALFORMED_VALUE)?;
            let items = context.arrays.get(index).ok_or(HL_RUNTIME_MALFORMED_VALUE)?;
            output.push_str("Array([");
            for (position, item) in items.iter().enumerate() {
                if position != 0 { output.push_str(", "); }
                append_debug_value(context, *item, depth + 1, output)?;
                if output.len() > HL_RUNTIME_MAX_OUTPUT_BYTES { return Err(HL_RUNTIME_RESOURCE_LIMIT); }
            }
            output.push_str("])");
        }
        HL_VALUE_MAP => {
            let entries = map_entries(context, &value)?;
            output.push_str("Map([");
            for (position, (key, item)) in entries.iter().enumerate() {
                if position != 0 { output.push_str(", "); }
                output.push('(');
                append_debug_value(context, *key, depth + 1, output)?;
                output.push_str(", ");
                append_debug_value(context, *item, depth + 1, output)?;
                output.push(')');
                if output.len() > HL_RUNTIME_MAX_OUTPUT_BYTES { return Err(HL_RUNTIME_RESOURCE_LIMIT); }
            }
            output.push_str("])");
        }
        HL_VALUE_NUMBER | HL_VALUE_BOOL => return Err(HL_RUNTIME_MALFORMED_VALUE),
        _ => return Err(HL_RUNTIME_UNSUPPORTED_TAG),
    }
    if output.len() > HL_RUNTIME_MAX_OUTPUT_BYTES { return Err(HL_RUNTIME_RESOURCE_LIMIT); }
    Ok(())
}

/// Append one value using the same scalar/string formatting as Evaluator::eval_print.
/// Aggregate formatting is deliberately added only after its recursive representation
/// has been specified and parity-tested.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_print(
    context: *mut HlCraneliftContext,
    value: *const HlCraneliftValue,
) -> i32 {
    if context.is_null() || value.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let value = unsafe { *value };
    let mut rendered = match value.tag {
        HL_VALUE_NUMBER if value.flags == 0 => format!("{}", f64::from_bits(value.payload)).into_bytes(),
        HL_VALUE_BOOL if value.flags == 0 && value.payload <= 1 =>
            if value.payload == 1 { b"true".to_vec() } else { b"false".to_vec() },
        HL_VALUE_STRING => match string_bytes(context, &value) {
            Ok(bytes) => bytes.to_vec(),
            Err(status) => return status,
        },
        HL_VALUE_ARRAY | HL_VALUE_MAP => {
            let mut debug = String::new();
            if let Err(status) = append_debug_value(context, value, 0, &mut debug) { return status; }
            debug.into_bytes()
        }
        HL_VALUE_BOOL | HL_VALUE_NUMBER => return HL_RUNTIME_MALFORMED_VALUE,
        _ => return HL_RUNTIME_UNSUPPORTED_TAG,
    };
    let required = rendered.len().checked_add(1).ok_or(HL_RUNTIME_INVALID_LIMIT);
    let required = match required { Ok(size) => size, Err(status) => return status };
    if required > HL_RUNTIME_MAX_OUTPUT_BYTES.saturating_sub(context.output.len()) {
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"runtime output budget exceeded");
        return HL_RUNTIME_RESOURCE_LIMIT;
    }
    if context.output.try_reserve(required).is_err() { return HL_RUNTIME_OUT_OF_MEMORY; }
    context.output.append(&mut rendered);
    context.output.push(b'\n');
    HL_RUNTIME_OK
}

/// Copy accumulated output into caller-owned storage. The buffer is unchanged
/// when capacity is insufficient; output is not consumed by this operation.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_output_copy(
    context: *const HlCraneliftContext,
    out_bytes: *mut u8,
    capacity: usize,
    out_length: *mut usize,
) -> i32 {
    if context.is_null() || out_length.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    if out_bytes.is_null() || capacity < context.output.len() {
        return HL_RUNTIME_BUFFER_TOO_SMALL;
    }
    if !context.output.is_empty() {
        unsafe { core::ptr::copy_nonoverlapping(context.output.as_ptr(), out_bytes, context.output.len()); }
    }
    unsafe { *out_length = context.output.len(); }
    HL_RUNTIME_OK
}

/// Clear accumulated output after the host has consumed it.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_context_output_clear(
    context: *mut HlCraneliftContext,
) -> i32 {
    if context.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    context.output.clear();
    HL_RUNTIME_OK
}

fn string_bytes<'a>(context: &'a HlCraneliftContext, value: &HlCraneliftValue) -> Result<&'a [u8], i32> {
    if value.tag != HL_VALUE_STRING { return Err(HL_RUNTIME_UNSUPPORTED_TAG); }
    if value.flags != 0 || value.payload == 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
    let index = usize::try_from(value.payload - 1).map_err(|_| HL_RUNTIME_MALFORMED_VALUE)?;
    context.strings.get(index).map(Vec::as_slice).ok_or(HL_RUNTIME_MALFORMED_VALUE)
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_string_new(context: *mut HlCraneliftContext, bytes: *const u8, length: usize, out_value: *mut HlCraneliftValue) -> i32 {
    if context.is_null() || out_value.is_null() || (bytes.is_null() && length != 0) { return HL_RUNTIME_NULL_POINTER; }
    if length > isize::MAX as usize { return HL_RUNTIME_INVALID_LIMIT; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let input = if length == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(bytes, length) } };
    if core::str::from_utf8(input).is_err() { return HL_RUNTIME_INVALID_UTF8; }
    let Ok(length_u64) = u64::try_from(length) else { return HL_RUNTIME_INVALID_LIMIT; };
    let descriptor_bytes = size_of::<Vec<u8>>() as u64;
    let Some(charge) = length_u64.checked_add(descriptor_bytes) else {
        return HL_RUNTIME_INVALID_LIMIT;
    };
    if charge > context.max_heap_bytes.saturating_sub(context.heap_bytes) {
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"runtime string heap budget exceeded");
        return HL_RUNTIME_RESOURCE_LIMIT;
    }
    if context.strings.try_reserve(1).is_err() { return HL_RUNTIME_OUT_OF_MEMORY; }
    let mut owned = Vec::new();
    if owned.try_reserve_exact(length).is_err() { return HL_RUNTIME_OUT_OF_MEMORY; }
    owned.extend_from_slice(input);
    let Some(handle) = context.strings.len().checked_add(1).and_then(|n| u64::try_from(n).ok()) else { return HL_RUNTIME_INVALID_LIMIT; };
    context.strings.push(owned);
    context.heap_bytes += charge;
    unsafe { *out_value = HlCraneliftValue { tag: HL_VALUE_STRING, flags: 0, payload: handle }; }
    HL_RUNTIME_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_string_truthy(context: *const HlCraneliftContext, value: *const HlCraneliftValue, out_bool: *mut u8) -> i32 {
    if context.is_null() || value.is_null() || out_bool.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let value = unsafe { *value };
    let bytes = match string_bytes(context, &value) { Ok(bytes) => bytes, Err(status) => return status };
    unsafe { *out_bool = u8::from(!bytes.is_empty()); }
    HL_RUNTIME_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_string_equal(context: *const HlCraneliftContext, left: *const HlCraneliftValue, right: *const HlCraneliftValue, out_bool: *mut u8) -> i32 {
    if context.is_null() || left.is_null() || right.is_null() || out_bool.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let left = match string_bytes(context, unsafe { &*left }) { Ok(bytes) => bytes, Err(status) => return status };
    let right = match string_bytes(context, unsafe { &*right }) { Ok(bytes) => bytes, Err(status) => return status };
    unsafe { *out_bool = u8::from(left == right); }
    HL_RUNTIME_OK
}

fn numeric_index(value: &HlCraneliftValue) -> Result<usize, i32> {
    if value.tag != HL_VALUE_NUMBER { return Err(HL_RUNTIME_UNSUPPORTED_TAG); }
    if value.flags != 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
    let number = f64::from_bits(value.payload);
    if !number.is_finite() || number < 0.0 || number.fract() != 0.0 || number >= usize::MAX as f64 {
        return Err(HL_RUNTIME_INVALID_INDEX);
    }
    Ok(number as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_string_len(
    context: *const HlCraneliftContext,
    value: *const HlCraneliftValue,
    out_length: *mut usize,
) -> i32 {
    if context.is_null() || value.is_null() || out_length.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let bytes = match string_bytes(context, unsafe { &*value }) { Ok(bytes) => bytes, Err(status) => return status };
    let string = core::str::from_utf8(bytes).expect("context strings are validated on creation");
    unsafe { *out_length = string.chars().count(); }
    HL_RUNTIME_OK
}

/// Index a string by Unicode scalar value, matching the interpreter's chars().nth().
/// The selected character is copied into a new context-owned string handle.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_string_index(
    context: *mut HlCraneliftContext,
    value: *const HlCraneliftValue,
    index: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || value.is_null() || index.is_null() || out_value.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    let context_ref = unsafe { &*context };
    if context_ref.error_code != HL_RUNTIME_OK { return context_ref.error_code; }
    let index = match numeric_index(unsafe { &*index }) { Ok(index) => index, Err(status) => return status };
    let bytes = match string_bytes(context_ref, unsafe { &*value }) { Ok(bytes) => bytes, Err(status) => return status };
    let string = core::str::from_utf8(bytes).expect("context strings are validated on creation");
    let Some(character) = string.chars().nth(index) else { return HL_RUNTIME_OUT_OF_BOUNDS; };
    let mut encoded = [0u8; 4];
    let encoded = character.encode_utf8(&mut encoded);
    hl_cranelift_string_new(context, encoded.as_ptr(), encoded.len(), out_value)
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_string_copy(context: *const HlCraneliftContext, value: *const HlCraneliftValue, out_bytes: *mut u8, capacity: usize, out_length: *mut usize) -> i32 {
    if context.is_null() || value.is_null() || out_length.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let bytes = match string_bytes(context, unsafe { &*value }) { Ok(bytes) => bytes, Err(status) => return status };
    if out_bytes.is_null() || capacity < bytes.len() { return HL_RUNTIME_BUFFER_TOO_SMALL; }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_bytes, bytes.len()); *out_length = bytes.len(); }
    HL_RUNTIME_OK
}
fn array_items<'a>(
    context: &'a HlCraneliftContext,
    value: &HlCraneliftValue,
) -> Result<&'a [HlCraneliftValue], i32> {
    if value.tag != HL_VALUE_ARRAY { return Err(HL_RUNTIME_UNSUPPORTED_TAG); }
    if value.flags != 0 || value.payload == 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
    let index = usize::try_from(value.payload - 1).map_err(|_| HL_RUNTIME_MALFORMED_VALUE)?;
    context.arrays.get(index).map(Vec::as_slice).ok_or(HL_RUNTIME_MALFORMED_VALUE)
}

fn allocate_array(
    context: &mut HlCraneliftContext,
    values: Vec<HlCraneliftValue>,
) -> Result<HlCraneliftValue, i32> {
    let descriptor = size_of::<Vec<HlCraneliftValue>>() as u64;
    let item_count = u64::try_from(values.len()).map_err(|_| HL_RUNTIME_INVALID_LIMIT)?;
    let items_bytes = item_count
        .checked_mul(size_of::<HlCraneliftValue>() as u64)
        .ok_or(HL_RUNTIME_INVALID_LIMIT)?;
    let charge = descriptor.checked_add(items_bytes).ok_or(HL_RUNTIME_INVALID_LIMIT)?;
    if charge > context.max_heap_bytes.saturating_sub(context.heap_bytes) {
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"runtime aggregate heap budget exceeded");
        return Err(HL_RUNTIME_RESOURCE_LIMIT);
    }
    context.arrays.try_reserve(1).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
    let handle = context.arrays.len().checked_add(1)
        .and_then(|n| u64::try_from(n).ok()).ok_or(HL_RUNTIME_INVALID_LIMIT)?;
    context.arrays.push(values);
    context.heap_bytes += charge;
    Ok(HlCraneliftValue { tag: HL_VALUE_ARRAY, flags: 0, payload: handle })
}

fn map_entries<'a>(
    context: &'a HlCraneliftContext,
    value: &HlCraneliftValue,
) -> Result<&'a [(HlCraneliftValue, HlCraneliftValue)], i32> {
    if value.tag != HL_VALUE_MAP { return Err(HL_RUNTIME_UNSUPPORTED_TAG); }
    if value.flags != 0 || value.payload == 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
    let index = usize::try_from(value.payload - 1).map_err(|_| HL_RUNTIME_MALFORMED_VALUE)?;
    context.maps.get(index).map(Vec::as_slice).ok_or(HL_RUNTIME_MALFORMED_VALUE)
}

fn allocate_map(
    context: &mut HlCraneliftContext,
    entries: Vec<(HlCraneliftValue, HlCraneliftValue)>,
) -> Result<HlCraneliftValue, i32> {
    let descriptor = size_of::<Vec<(HlCraneliftValue, HlCraneliftValue)>>() as u64;
    let entry_count = u64::try_from(entries.len()).map_err(|_| HL_RUNTIME_INVALID_LIMIT)?;
    let entry_bytes = entry_count
        .checked_mul(size_of::<(HlCraneliftValue, HlCraneliftValue)>() as u64)
        .ok_or(HL_RUNTIME_INVALID_LIMIT)?;
    let charge = descriptor.checked_add(entry_bytes).ok_or(HL_RUNTIME_INVALID_LIMIT)?;
    if charge > context.max_heap_bytes.saturating_sub(context.heap_bytes) {
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"runtime aggregate heap budget exceeded");
        return Err(HL_RUNTIME_RESOURCE_LIMIT);
    }
    context.maps.try_reserve(1).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
    let handle = context.maps.len().checked_add(1)
        .and_then(|n| u64::try_from(n).ok()).ok_or(HL_RUNTIME_INVALID_LIMIT)?;
    context.maps.push(entries);
    context.heap_bytes += charge;
    Ok(HlCraneliftValue { tag: HL_VALUE_MAP, flags: 0, payload: handle })
}

fn clone_context_value(
    context: &mut HlCraneliftContext,
    value: HlCraneliftValue,
    depth: usize,
) -> Result<HlCraneliftValue, i32> {
    if depth > 256 { return Err(HL_RUNTIME_RESOURCE_LIMIT); }
    match value.tag {
        HL_VALUE_NUMBER => {
            if value.flags != 0 { Err(HL_RUNTIME_MALFORMED_VALUE) } else { Ok(value) }
        }
        HL_VALUE_BOOL => {
            if value.flags != 0 || value.payload > 1 { Err(HL_RUNTIME_MALFORMED_VALUE) } else { Ok(value) }
        }
        HL_VALUE_STRING => {
            string_bytes(context, &value)?;
            Ok(value)
        }
        HL_VALUE_ARRAY => {
            let index = usize::try_from(value.payload.checked_sub(1).ok_or(HL_RUNTIME_MALFORMED_VALUE)?)
                .map_err(|_| HL_RUNTIME_MALFORMED_VALUE)?;
            if value.flags != 0 || index >= context.arrays.len() { return Err(HL_RUNTIME_MALFORMED_VALUE); }
            let source = &context.arrays[index];
            let mut snapshot = Vec::new();
            snapshot.try_reserve_exact(source.len()).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
            snapshot.extend_from_slice(source);
            let mut cloned = Vec::new();
            cloned.try_reserve_exact(snapshot.len()).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
            for item in snapshot {
                cloned.push(clone_context_value(context, item, depth + 1)?);
            }
            allocate_array(context, cloned)
        }
        HL_VALUE_MAP => {
            let index = usize::try_from(value.payload.checked_sub(1).ok_or(HL_RUNTIME_MALFORMED_VALUE)?)
                .map_err(|_| HL_RUNTIME_MALFORMED_VALUE)?;
            if value.flags != 0 || index >= context.maps.len() { return Err(HL_RUNTIME_MALFORMED_VALUE); }
            let source = &context.maps[index];
            let mut snapshot = Vec::new();
            snapshot.try_reserve_exact(source.len()).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
            snapshot.extend_from_slice(source);
            let mut cloned = Vec::new();
            cloned.try_reserve_exact(snapshot.len()).map_err(|_| HL_RUNTIME_OUT_OF_MEMORY)?;
            for (key, item) in snapshot {
                let key = clone_context_value(context, key, depth + 1)?;
                let item = clone_context_value(context, item, depth + 1)?;
                cloned.push((key, item));
            }
            allocate_map(context, cloned)
        }
        _ => Err(HL_RUNTIME_UNSUPPORTED_TAG),
    }
}

/// Construct an array with value-copy semantics. Nested arrays are deep-cloned;
/// immutable string handles may be shared for the lifetime of the context.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_array_new(
    context: *mut HlCraneliftContext,
    items: *const HlCraneliftValue,
    length: usize,
    out_array: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || out_array.is_null() || (items.is_null() && length != 0) {
        return HL_RUNTIME_NULL_POINTER;
    }
    if length > (isize::MAX as usize) / size_of::<HlCraneliftValue>() { return HL_RUNTIME_INVALID_LIMIT; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let input = if length == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(items, length) } };
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_heap = context.heap_bytes;
    let mut values = Vec::new();
    if values.try_reserve_exact(length).is_err() { return HL_RUNTIME_OUT_OF_MEMORY; }
    for item in input {
        match clone_context_value(context, *item, 0) {
            Ok(value) => values.push(value),
            Err(status) => {
                context.arrays.truncate(checkpoint_arrays);
                context.heap_bytes = checkpoint_heap;
                return status;
            }
        }
    }
    match allocate_array(context, values) {
        Ok(array) => { unsafe { *out_array = array; } HL_RUNTIME_OK }
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.heap_bytes = checkpoint_heap;
            status
        }
    }
}

/// Deep-copy an array, matching the interpreter's Vec<Value> clone semantics.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_array_clone(
    context: *mut HlCraneliftContext,
    array: *const HlCraneliftValue,
    out_array: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || array.is_null() || out_array.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_heap = context.heap_bytes;
    match clone_context_value(context, unsafe { *array }, 0) {
        Ok(clone) => { unsafe { *out_array = clone; } HL_RUNTIME_OK }
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.heap_bytes = checkpoint_heap;
            status
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_array_len(
    context: *const HlCraneliftContext,
    array: *const HlCraneliftValue,
    out_length: *mut usize,
) -> i32 {
    if context.is_null() || array.is_null() || out_length.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let items = match array_items(context, unsafe { &*array }) { Ok(items) => items, Err(status) => return status };
    unsafe { *out_length = items.len(); }
    HL_RUNTIME_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_array_truthy(
    context: *const HlCraneliftContext,
    array: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if context.is_null() || array.is_null() || out_bool.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    if let Err(status) = array_items(context, unsafe { &*array }) { return status; }
    unsafe { *out_bool = 1; }
    HL_RUNTIME_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_array_get(
    context: *mut HlCraneliftContext,
    array: *const HlCraneliftValue,
    index: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || array.is_null() || index.is_null() || out_value.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let index = match numeric_index(unsafe { &*index }) { Ok(index) => index, Err(status) => return status };
    let items = match array_items(context, unsafe { &*array }) { Ok(items) => items, Err(status) => return status };
    let Some(item) = items.get(index).copied() else { return HL_RUNTIME_OUT_OF_BOUNDS; };
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_heap = context.heap_bytes;
    match clone_context_value(context, item, 0) {
        Ok(value) => { unsafe { *out_value = value; } HL_RUNTIME_OK }
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.heap_bytes = checkpoint_heap;
            status
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_array_set(
    context: *mut HlCraneliftContext,
    array: *const HlCraneliftValue,
    index: *const HlCraneliftValue,
    value: *const HlCraneliftValue,
) -> i32 {
    if context.is_null() || array.is_null() || index.is_null() || value.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let array_value = unsafe { *array };
    let array_index = match numeric_index(unsafe { &*index }) { Ok(index) => index, Err(status) => return status };
    if array_value.tag != HL_VALUE_ARRAY { return HL_RUNTIME_UNSUPPORTED_TAG; }
    if array_value.flags != 0 || array_value.payload == 0 { return HL_RUNTIME_MALFORMED_VALUE; }
    let handle = match usize::try_from(array_value.payload - 1) {
        Ok(handle) if handle < context.arrays.len() => handle,
        _ => return HL_RUNTIME_MALFORMED_VALUE,
    };
    if array_index >= context.arrays[handle].len() { return HL_RUNTIME_OUT_OF_BOUNDS; }
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_heap = context.heap_bytes;
    let cloned = match clone_context_value(context, unsafe { *value }, 0) {
        Ok(value) => value,
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.heap_bytes = checkpoint_heap;
            return status;
        }
    };
    context.arrays[handle][array_index] = cloned;
    HL_RUNTIME_OK
}

fn context_values_equal(
    context: &HlCraneliftContext,
    left: HlCraneliftValue,
    right: HlCraneliftValue,
    depth: usize,
) -> Result<bool, i32> {
    if depth > 256 { return Err(HL_RUNTIME_RESOURCE_LIMIT); }
    if left.tag != right.tag { return Ok(false); }
    match left.tag {
        HL_VALUE_NUMBER => {
            if left.flags != 0 || right.flags != 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
            Ok(f64::from_bits(left.payload) == f64::from_bits(right.payload))
        }
        HL_VALUE_BOOL => {
            if left.flags != 0 || right.flags != 0 || left.payload > 1 || right.payload > 1 {
                return Err(HL_RUNTIME_MALFORMED_VALUE);
            }
            Ok(left.payload == right.payload)
        }
        HL_VALUE_STRING => {
            Ok(string_bytes(context, &left)? == string_bytes(context, &right)?)
        }
        HL_VALUE_ARRAY => {
            if left.flags != 0 || right.flags != 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
            let left_items = array_items(context, &left)?;
            let right_items = array_items(context, &right)?;
            if left.payload == right.payload { return Ok(true); }
            if left_items.len() != right_items.len() { return Ok(false); }
            for (left_item, right_item) in left_items.iter().copied().zip(right_items.iter().copied()) {
                if !context_values_equal(context, left_item, right_item, depth + 1)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        HL_VALUE_MAP => {
            if left.flags != 0 || right.flags != 0 { return Err(HL_RUNTIME_MALFORMED_VALUE); }
            let left_entries = map_entries(context, &left)?;
            let right_entries = map_entries(context, &right)?;
            if left.payload == right.payload { return Ok(true); }
            if left_entries.len() != right_entries.len() { return Ok(false); }
            for ((left_key, left_value), (right_key, right_value)) in
                left_entries.iter().copied().zip(right_entries.iter().copied())
            {
                if !context_values_equal(context, left_key, right_key, depth + 1)?
                    || !context_values_equal(context, left_value, right_value, depth + 1)?
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Err(HL_RUNTIME_UNSUPPORTED_TAG),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_value_equal_context(
    context: *const HlCraneliftContext,
    left: *const HlCraneliftValue,
    right: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if context.is_null() || left.is_null() || right.is_null() || out_bool.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    match context_values_equal(context, unsafe { *left }, unsafe { *right }, 0) {
        Ok(equal) => {
            unsafe { *out_bool = u8::from(equal); }
            HL_RUNTIME_OK
        }
        Err(status) => status,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_map_new(
    context: *mut HlCraneliftContext,
    entries: *const HlCraneliftMapEntry,
    length: usize,
    out_map: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || out_map.is_null() || (entries.is_null() && length != 0) {
        return HL_RUNTIME_NULL_POINTER;
    }
    if length > (isize::MAX as usize) / size_of::<HlCraneliftMapEntry>() {
        return HL_RUNTIME_INVALID_LIMIT;
    }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let input = if length == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(entries, length) } };
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_maps = context.maps.len();
    let checkpoint_heap = context.heap_bytes;
    let mut values = Vec::new();
    if values.try_reserve_exact(length).is_err() { return HL_RUNTIME_OUT_OF_MEMORY; }
    for entry in input {
        let key = match clone_context_value(context, entry.key, 0) {
            Ok(value) => value,
            Err(status) => {
                context.arrays.truncate(checkpoint_arrays);
                context.maps.truncate(checkpoint_maps);
                context.heap_bytes = checkpoint_heap;
                return status;
            }
        };
        let value = match clone_context_value(context, entry.value, 0) {
            Ok(value) => value,
            Err(status) => {
                context.arrays.truncate(checkpoint_arrays);
                context.maps.truncate(checkpoint_maps);
                context.heap_bytes = checkpoint_heap;
                return status;
            }
        };
        values.push((key, value));
    }
    match allocate_map(context, values) {
        Ok(map) => { unsafe { *out_map = map; } HL_RUNTIME_OK }
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.maps.truncate(checkpoint_maps);
            context.heap_bytes = checkpoint_heap;
            status
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_map_clone(
    context: *mut HlCraneliftContext,
    map: *const HlCraneliftValue,
    out_map: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || map.is_null() || out_map.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_maps = context.maps.len();
    let checkpoint_heap = context.heap_bytes;
    match clone_context_value(context, unsafe { *map }, 0) {
        Ok(clone) => { unsafe { *out_map = clone; } HL_RUNTIME_OK }
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.maps.truncate(checkpoint_maps);
            context.heap_bytes = checkpoint_heap;
            status
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_map_len(
    context: *const HlCraneliftContext,
    map: *const HlCraneliftValue,
    out_length: *mut usize,
) -> i32 {
    if context.is_null() || map.is_null() || out_length.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let entries = match map_entries(context, unsafe { &*map }) { Ok(entries) => entries, Err(status) => return status };
    unsafe { *out_length = entries.len(); }
    HL_RUNTIME_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_map_truthy(
    context: *const HlCraneliftContext,
    map: *const HlCraneliftValue,
    out_bool: *mut u8,
) -> i32 {
    if context.is_null() || map.is_null() || out_bool.is_null() { return HL_RUNTIME_NULL_POINTER; }
    let context = unsafe { &*context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    if let Err(status) = map_entries(context, unsafe { &*map }) { return status; }
    unsafe { *out_bool = 1; }
    HL_RUNTIME_OK
}

/// Lookup returns a deep clone of the value; the first matching key wins,
/// preserving the interpreter's ordered Vec<(Value, Value)> semantics.
#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_map_get(
    context: *mut HlCraneliftContext,
    map: *const HlCraneliftValue,
    key: *const HlCraneliftValue,
    out_value: *mut HlCraneliftValue,
) -> i32 {
    if context.is_null() || map.is_null() || key.is_null() || out_value.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let entries = match map_entries(context, unsafe { &*map }) { Ok(entries) => entries, Err(status) => return status };
    let mut found = None;
    for (candidate, value) in entries.iter().copied() {
        match context_values_equal(context, candidate, unsafe { *key }, 0) {
            Ok(true) => { found = Some(value); break; }
            Ok(false) => {}
            Err(status) => return status,
        }
    }
    let Some(value) = found else { return HL_RUNTIME_KEY_NOT_FOUND; };
    let checkpoint_arrays = context.arrays.len();
    let checkpoint_maps = context.maps.len();
    let checkpoint_heap = context.heap_bytes;
    match clone_context_value(context, value, 0) {
        Ok(value) => { unsafe { *out_value = value; } HL_RUNTIME_OK }
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.maps.truncate(checkpoint_maps);
            context.heap_bytes = checkpoint_heap;
            status
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hl_cranelift_map_set(
    context: *mut HlCraneliftContext,
    map: *const HlCraneliftValue,
    key: *const HlCraneliftValue,
    value: *const HlCraneliftValue,
) -> i32 {
    if context.is_null() || map.is_null() || key.is_null() || value.is_null() {
        return HL_RUNTIME_NULL_POINTER;
    }
    let context = unsafe { &mut *context };
    if context.error_code != HL_RUNTIME_OK { return context.error_code; }
    let map_value = unsafe { *map };
    if map_value.tag != HL_VALUE_MAP { return HL_RUNTIME_UNSUPPORTED_TAG; }
    if map_value.flags != 0 || map_value.payload == 0 { return HL_RUNTIME_MALFORMED_VALUE; }
    let handle = match usize::try_from(map_value.payload - 1) {
        Ok(handle) if handle < context.maps.len() => handle,
        _ => return HL_RUNTIME_MALFORMED_VALUE,
    };
    let key_value = unsafe { *key };
    let mut existing = None;
    for (index, (candidate, _)) in context.maps[handle].iter().copied().enumerate() {
        match context_values_equal(context, candidate, key_value, 0) {
            Ok(true) => { existing = Some(index); break; }
            Ok(false) => {}
            Err(status) => return status,
        }
    }

    let checkpoint_arrays = context.arrays.len();
    let checkpoint_maps = context.maps.len();
    let checkpoint_heap = context.heap_bytes;
    if let Some(index) = existing {
        let cloned_value = match clone_context_value(context, unsafe { *value }, 0) {
            Ok(value) => value,
            Err(status) => {
                context.arrays.truncate(checkpoint_arrays);
                context.maps.truncate(checkpoint_maps);
                context.heap_bytes = checkpoint_heap;
                return status;
            }
        };
        context.maps[handle][index].1 = cloned_value;
        return HL_RUNTIME_OK;
    }

    let entry_charge = size_of::<(HlCraneliftValue, HlCraneliftValue)>() as u64;
    if entry_charge > context.max_heap_bytes.saturating_sub(context.heap_bytes) {
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"runtime aggregate heap budget exceeded");
        return HL_RUNTIME_RESOURCE_LIMIT;
    }
    if context.maps[handle].try_reserve(1).is_err() { return HL_RUNTIME_OUT_OF_MEMORY; }
    let cloned_key = match clone_context_value(context, key_value, 0) {
        Ok(value) => value,
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.maps.truncate(checkpoint_maps);
            context.heap_bytes = checkpoint_heap;
            return status;
        }
    };
    let cloned_value = match clone_context_value(context, unsafe { *value }, 0) {
        Ok(value) => value,
        Err(status) => {
            context.arrays.truncate(checkpoint_arrays);
            context.maps.truncate(checkpoint_maps);
            context.heap_bytes = checkpoint_heap;
            return status;
        }
    };
    if entry_charge > context.max_heap_bytes.saturating_sub(context.heap_bytes) {
        context.arrays.truncate(checkpoint_arrays);
        context.maps.truncate(checkpoint_maps);
        context.heap_bytes = checkpoint_heap;
        context.set_error(HL_RUNTIME_RESOURCE_LIMIT, b"runtime aggregate heap budget exceeded");
        return HL_RUNTIME_RESOURCE_LIMIT;
    }
    context.maps[handle].push((cloned_key, cloned_value));
    context.heap_bytes += entry_charge;
    HL_RUNTIME_OK
}

const _: () = {
    assert!(size_of::<HlCraneliftValue>() == 16);
    assert!(align_of::<HlCraneliftValue>() == 8);
    assert!(offset_of!(HlCraneliftValue, tag) == 0);
    assert!(offset_of!(HlCraneliftValue, flags) == 4);
    assert!(offset_of!(HlCraneliftValue, payload) == 8);
    assert!(size_of::<HlCraneliftMapEntry>() == 32);
    assert!(align_of::<HlCraneliftMapEntry>() == 8);
    assert!(offset_of!(HlCraneliftMapEntry, key) == 0);
    assert!(offset_of!(HlCraneliftMapEntry, value) == 16);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_layout_is_fixed() {
        assert_eq!(size_of::<HlCraneliftValue>(), 16);
        assert_eq!(align_of::<HlCraneliftValue>(), 8);
        assert_eq!(offset_of!(HlCraneliftValue, tag), 0);
        assert_eq!(offset_of!(HlCraneliftValue, flags), 4);
        assert_eq!(offset_of!(HlCraneliftValue, payload), 8);
        assert_eq!(size_of::<HlCraneliftMapEntry>(), 32);
        assert_eq!(align_of::<HlCraneliftMapEntry>(), 8);
        assert_eq!(offset_of!(HlCraneliftMapEntry, key), 0);
        assert_eq!(offset_of!(HlCraneliftMapEntry, value), 16);
    }

    #[test]
    fn truthiness_matches_interpreter_scalar_rules() {
        for (value, expected) in [
            (HlCraneliftValue::number(0.0), 0),
            (HlCraneliftValue::number(-0.0), 0),
            (HlCraneliftValue::number(2.0), 1),
            (HlCraneliftValue::number(f64::NAN), 1),
            (HlCraneliftValue::boolean(false), 0),
            (HlCraneliftValue::boolean(true), 1),
        ] {
            let mut actual = 9;
            assert_eq!(hl_cranelift_value_truthy(&value, &mut actual), HL_RUNTIME_OK);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn equality_matches_number_and_boolean_semantics() {
        let cases = [
            (HlCraneliftValue::number(2.0), HlCraneliftValue::number(2.0), 1),
            (HlCraneliftValue::number(0.0), HlCraneliftValue::number(-0.0), 1),
            (HlCraneliftValue::number(f64::NAN), HlCraneliftValue::number(f64::NAN), 0),
            (HlCraneliftValue::boolean(true), HlCraneliftValue::boolean(true), 1),
            (HlCraneliftValue::boolean(true), HlCraneliftValue::boolean(false), 0),
            (HlCraneliftValue::boolean(true), HlCraneliftValue::number(1.0), 0),
        ];
        for (left, right, expected) in cases {
            let mut actual = 9;
            assert_eq!(hl_cranelift_value_equal(&left, &right, &mut actual), HL_RUNTIME_OK);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn number_arithmetic_writes_typed_results() {
        let left = HlCraneliftValue::number(6.0);
        let right = HlCraneliftValue::number(7.0);
        let mut out = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_number_add(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(13.0));
        assert_eq!(hl_cranelift_number_sub(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(-1.0));
        assert_eq!(hl_cranelift_number_mul(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(42.0));
        assert_eq!(hl_cranelift_number_div(&left, &right, &mut out), HL_RUNTIME_OK);
        assert_eq!(out.as_number(), Some(6.0 / 7.0));

        let zero = HlCraneliftValue::number(-0.0);
        let before = out;
        assert_eq!(hl_cranelift_number_div(&left, &zero, &mut out), HL_RUNTIME_DIVISION_BY_ZERO);
        assert_eq!(out, before);
    }

    #[test]
    fn failures_leave_output_unchanged() {
        let boolean = HlCraneliftValue::boolean(true);
        let number = HlCraneliftValue::number(1.0);
        let mut output = HlCraneliftValue::number(123.0);
        let before = output;
        assert_eq!(hl_cranelift_number_add(&boolean, &number, &mut output), HL_RUNTIME_UNSUPPORTED_TAG);
        assert_eq!(output, before);

        let malformed = HlCraneliftValue { tag: HL_VALUE_BOOL, flags: 0, payload: 2 };
        let mut truth = 77;
        assert_eq!(hl_cranelift_value_truthy(&malformed, &mut truth), HL_RUNTIME_MALFORMED_VALUE);
        assert_eq!(truth, 77);
    }

    #[test]
    fn context_enforces_step_budget_and_returns_diagnostic() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(2, 1024, &mut context), HL_RUNTIME_OK);
        assert!(!context.is_null());
        assert_eq!(hl_cranelift_context_consume_step(context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_consume_step(context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_consume_step(context), HL_RUNTIME_RESOURCE_LIMIT);

        let mut message = [0u8; 128];
        let mut length = 0usize;
        let mut error_code = 0i32;
        assert_eq!(
            hl_cranelift_context_last_error(context, message.as_mut_ptr(), message.len(), &mut length, &mut error_code),
            HL_RUNTIME_OK
        );
        assert_eq!(error_code, HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(&message[..length], b"evaluation step budget exceeded");
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn context_creation_failure_preserves_output_pointer() {
        let sentinel = 1usize as *mut HlCraneliftContext;
        let mut context = sentinel;
        assert_eq!(hl_cranelift_context_create(0, 1024, &mut context), HL_RUNTIME_INVALID_LIMIT);
        assert_eq!(context, sentinel);
        assert_eq!(hl_cranelift_context_create(1, 1024, core::ptr::null_mut()), HL_RUNTIME_NULL_POINTER);
    }

    #[test]
    fn generated_runtime_errors_keep_actionable_diagnostics_and_first_failure() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10, 1024, &mut context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_record_error(context, HL_RUNTIME_KEY_NOT_FOUND), HL_RUNTIME_KEY_NOT_FOUND);
        assert_eq!(hl_cranelift_context_record_error(context, HL_RUNTIME_OUT_OF_BOUNDS), HL_RUNTIME_KEY_NOT_FOUND);

        let mut message = [0u8; 128];
        let mut length = 0usize;
        let mut code = HL_RUNTIME_OK;
        assert_eq!(
            hl_cranelift_context_last_error(context, message.as_mut_ptr(), message.len(), &mut length, &mut code),
            HL_RUNTIME_OK
        );
        assert_eq!(code, HL_RUNTIME_KEY_NOT_FOUND);
        assert_eq!(&message[..length], "Clave no encontrada en mapa".as_bytes());
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);

        let mut bounds_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10, 1024, &mut bounds_context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_record_error(bounds_context, HL_RUNTIME_OUT_OF_BOUNDS), HL_RUNTIME_OUT_OF_BOUNDS);
        message.fill(0);
        length = 0;
        code = HL_RUNTIME_OK;
        assert_eq!(
            hl_cranelift_context_last_error(bounds_context, message.as_mut_ptr(), message.len(), &mut length, &mut code),
            HL_RUNTIME_OK
        );
        assert_eq!(code, HL_RUNTIME_OUT_OF_BOUNDS);
        assert_eq!(&message[..length], "Índice fuera de rango".as_bytes());
        assert_eq!(hl_cranelift_context_destroy(bounds_context), HL_RUNTIME_OK);
    }

    #[test]
    fn context_error_buffer_failure_preserves_outputs() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1, 1024, &mut context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_consume_step(context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_consume_step(context), HL_RUNTIME_RESOURCE_LIMIT);
        let mut byte = 0x55;
        let mut length = 77usize;
        let mut code = 88i32;
        assert_eq!(
            hl_cranelift_context_last_error(context, &mut byte, 1, &mut length, &mut code),
            HL_RUNTIME_BUFFER_TOO_SMALL
        );
        assert_eq!(byte, 0x55);
        assert_eq!(length, 77);
        assert_eq!(code, 88);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn strings_preserve_embedded_nul_and_have_value_semantics() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 128, &mut context), HL_RUNTIME_OK);
        let source = [b'A', 0, b'B'];
        let mut first = HlCraneliftValue::boolean(false);
        let mut second = HlCraneliftValue::number(99.0);
        assert_eq!(hl_cranelift_string_new(context, source.as_ptr(), source.len(), &mut first), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_string_new(context, source.as_ptr(), source.len(), &mut second), HL_RUNTIME_OK);

        let mut equal = 0u8;
        assert_eq!(hl_cranelift_string_equal(context, &first, &second, &mut equal), HL_RUNTIME_OK);
        assert_eq!(equal, 1);
        let mut truthy = 0u8;
        assert_eq!(hl_cranelift_string_truthy(context, &first, &mut truthy), HL_RUNTIME_OK);
        assert_eq!(truthy, 1);

        let mut copied = [0u8; 3];
        let mut copied_len = 0usize;
        assert_eq!(
            hl_cranelift_string_copy(context, &first, copied.as_mut_ptr(), copied.len(), &mut copied_len),
            HL_RUNTIME_OK
        );
        assert_eq!(copied_len, 3);
        assert_eq!(copied, source);

        let mut empty = HlCraneliftValue::number(1.0);
        assert_eq!(hl_cranelift_string_new(context, core::ptr::null(), 0, &mut empty), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_string_truthy(context, &empty, &mut truthy), HL_RUNTIME_OK);
        assert_eq!(truthy, 0);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn strings_reject_invalid_utf8_and_enforce_heap_budget_atomically() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, (size_of::<Vec<u8>>() as u64) + 3, &mut context), HL_RUNTIME_OK);
        let valid = [b'a', b'b', b'c'];
        let mut output = HlCraneliftValue::number(77.0);
        assert_eq!(hl_cranelift_string_new(context, valid.as_ptr(), valid.len(), &mut output), HL_RUNTIME_OK);
        let before = output;

        let invalid = [0xC3u8, 0x28u8];
        assert_eq!(hl_cranelift_string_new(context, invalid.as_ptr(), invalid.len(), &mut output), HL_RUNTIME_INVALID_UTF8);
        assert_eq!(output, before);

        let extra = [b'x'];
        assert_eq!(hl_cranelift_string_new(context, extra.as_ptr(), extra.len(), &mut output), HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(output, before);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn string_length_and_index_use_unicode_scalar_values() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 256, &mut context), HL_RUNTIME_OK);
        let source = "ñA";
        let mut value = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, source.as_ptr(), source.len(), &mut value), HL_RUNTIME_OK);
        let mut length = 0usize;
        assert_eq!(hl_cranelift_string_len(context, &value, &mut length), HL_RUNTIME_OK);
        assert_eq!(length, 2);

        let zero = HlCraneliftValue::number(0.0);
        let one = HlCraneliftValue::number(1.0);
        let mut first = HlCraneliftValue::boolean(false);
        let mut second = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_index(context, &value, &zero, &mut first), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_string_index(context, &value, &one, &mut second), HL_RUNTIME_OK);
        let mut first_bytes = [0u8; 4];
        let mut first_length = 0usize;
        assert_eq!(hl_cranelift_string_copy(context, &first, first_bytes.as_mut_ptr(), first_bytes.len(), &mut first_length), HL_RUNTIME_OK);
        assert_eq!(&first_bytes[..first_length], "ñ".as_bytes());
        let mut second_bytes = [0u8; 4];
        let mut second_length = 0usize;
        assert_eq!(hl_cranelift_string_copy(context, &second, second_bytes.as_mut_ptr(), second_bytes.len(), &mut second_length), HL_RUNTIME_OK);
        assert_eq!(&second_bytes[..second_length], b"A");

        let out_of_range = HlCraneliftValue::number(2.0);
        let before = first;
        assert_eq!(hl_cranelift_string_index(context, &value, &out_of_range, &mut first), HL_RUNTIME_OUT_OF_BOUNDS);
        assert_eq!(first, before);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn string_copy_small_buffer_preserves_outputs() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10, 64, &mut context), HL_RUNTIME_OK);
        let source = b"abc";
        let mut value = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, source.as_ptr(), source.len(), &mut value), HL_RUNTIME_OK);
        let mut byte = 0x55;
        let mut length = 77usize;
        assert_eq!(
            hl_cranelift_string_copy(context, &value, &mut byte, 1, &mut length),
            HL_RUNTIME_BUFFER_TOO_SMALL
        );
        assert_eq!(byte, 0x55);
        assert_eq!(length, 77);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn arrays_support_heterogeneous_values_and_deep_copy_semantics() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut context), HL_RUNTIME_OK);
        let string_bytes = b"item";
        let mut string_value = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, string_bytes.as_ptr(), string_bytes.len(), &mut string_value), HL_RUNTIME_OK);
        let items = [
            HlCraneliftValue::number(1.0),
            HlCraneliftValue::boolean(true),
            string_value,
        ];
        let mut array = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_new(context, items.as_ptr(), items.len(), &mut array), HL_RUNTIME_OK);

        let mut length = 0usize;
        assert_eq!(hl_cranelift_array_len(context, &array, &mut length), HL_RUNTIME_OK);
        assert_eq!(length, 3);
        let mut truthy = 0u8;
        assert_eq!(hl_cranelift_array_truthy(context, &array, &mut truthy), HL_RUNTIME_OK);
        assert_eq!(truthy, 1);

        let zero = HlCraneliftValue::number(0.0);
        let mut first = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_get(context, &array, &zero, &mut first), HL_RUNTIME_OK);
        assert_eq!(first.as_number(), Some(1.0));
        let replacement = HlCraneliftValue::number(9.0);
        assert_eq!(hl_cranelift_array_set(context, &array, &zero, &replacement), HL_RUNTIME_OK);

        let mut clone = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_clone(context, &array, &mut clone), HL_RUNTIME_OK);
        let mut equal_before_mutation = 0u8;
        assert_eq!(hl_cranelift_value_equal_context(context, &array, &clone, &mut equal_before_mutation), HL_RUNTIME_OK);
        assert_eq!(equal_before_mutation, 1);
        let eight = HlCraneliftValue::number(8.0);
        assert_eq!(hl_cranelift_array_set(context, &array, &zero, &eight), HL_RUNTIME_OK);
        let mut cloned_first = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_get(context, &clone, &zero, &mut cloned_first), HL_RUNTIME_OK);
        assert_eq!(cloned_first.as_number(), Some(9.0));

        let mut equal = 0u8;
        assert_eq!(hl_cranelift_value_equal_context(context, &array, &clone, &mut equal), HL_RUNTIME_OK);
        assert_eq!(equal, 0);
        let mut last = HlCraneliftValue::boolean(false);
        let two = HlCraneliftValue::number(2.0);
        assert_eq!(hl_cranelift_array_get(context, &array, &two, &mut last), HL_RUNTIME_OK);
        assert_eq!(last, string_value);

        let out_of_range = HlCraneliftValue::number(3.0);
        let before = last;
        assert_eq!(hl_cranelift_array_get(context, &array, &out_of_range, &mut last), HL_RUNTIME_OUT_OF_BOUNDS);
        assert_eq!(last, before);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn nested_arrays_are_deep_cloned_on_construction_and_get() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut context), HL_RUNTIME_OK);
        let one = HlCraneliftValue::number(1.0);
        let mut inner = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_new(context, &one, 1, &mut inner), HL_RUNTIME_OK);
        let mut outer = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_new(context, &inner, 1, &mut outer), HL_RUNTIME_OK);

        let zero = HlCraneliftValue::number(0.0);
        let mut nested_copy = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_get(context, &outer, &zero, &mut nested_copy), HL_RUNTIME_OK);
        let ninety_nine = HlCraneliftValue::number(99.0);
        assert_eq!(hl_cranelift_array_set(context, &nested_copy, &zero, &ninety_nine), HL_RUNTIME_OK);

        let mut original_inner = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_get(context, &inner, &zero, &mut original_inner), HL_RUNTIME_OK);
        assert_eq!(original_inner.as_number(), Some(1.0));
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn array_heap_budget_failure_preserves_output() {
        let budget = size_of::<Vec<HlCraneliftValue>>() as u64 + size_of::<HlCraneliftValue>() as u64;
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10, budget, &mut context), HL_RUNTIME_OK);
        let items = [HlCraneliftValue::number(1.0), HlCraneliftValue::number(2.0)];
        let mut output = HlCraneliftValue::boolean(true);
        let before = output;
        assert_eq!(hl_cranelift_array_new(context, items.as_ptr(), items.len(), &mut output), HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(output, before);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn maps_preserve_order_copy_values_and_update_first_matching_key() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut context), HL_RUNTIME_OK);
        let key_bytes = b"port";
        let mut string_key = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, key_bytes.as_ptr(), key_bytes.len(), &mut string_key), HL_RUNTIME_OK);
        let entries = [
            HlCraneliftMapEntry { key: string_key, value: HlCraneliftValue::number(8080.0) },
            HlCraneliftMapEntry { key: string_key, value: HlCraneliftValue::number(8081.0) },
        ];
        let mut map = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_new(context, entries.as_ptr(), entries.len(), &mut map), HL_RUNTIME_OK);
        let mut length = 0usize;
        assert_eq!(hl_cranelift_map_len(context, &map, &mut length), HL_RUNTIME_OK);
        assert_eq!(length, 2);

        let mut result = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_get(context, &map, &string_key, &mut result), HL_RUNTIME_OK);
        assert_eq!(result.as_number(), Some(8080.0));

        let mut clone = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_clone(context, &map, &mut clone), HL_RUNTIME_OK);
        let mut equal_before_update = 0u8;
        assert_eq!(hl_cranelift_value_equal_context(context, &map, &clone, &mut equal_before_update), HL_RUNTIME_OK);
        assert_eq!(equal_before_update, 1);
        let updated = HlCraneliftValue::number(9090.0);
        assert_eq!(hl_cranelift_map_set(context, &map, &string_key, &updated), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_map_get(context, &clone, &string_key, &mut result), HL_RUNTIME_OK);
        assert_eq!(result.as_number(), Some(8080.0));

        let mut equal = 1u8;
        assert_eq!(hl_cranelift_value_equal_context(context, &map, &clone, &mut equal), HL_RUNTIME_OK);
        assert_eq!(equal, 0);

        let missing = HlCraneliftValue::boolean(true);
        let before = result;
        assert_eq!(hl_cranelift_map_get(context, &map, &missing, &mut result), HL_RUNTIME_KEY_NOT_FOUND);
        assert_eq!(result, before);
        assert_eq!(hl_cranelift_map_set(context, &map, &missing, &string_key), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_map_len(context, &map, &mut length), HL_RUNTIME_OK);
        assert_eq!(length, 3);
        assert_eq!(hl_cranelift_map_get(context, &map, &missing, &mut result), HL_RUNTIME_OK);
        assert_eq!(result, string_key);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn map_values_deep_clone_nested_arrays() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut context), HL_RUNTIME_OK);
        let one = HlCraneliftValue::number(1.0);
        let mut array = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_new(context, &one, 1, &mut array), HL_RUNTIME_OK);
        let entry = HlCraneliftMapEntry {
            key: HlCraneliftValue::boolean(true),
            value: array,
        };
        let mut map = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_new(context, &entry, 1, &mut map), HL_RUNTIME_OK);
        let mut extracted = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_get(context, &map, &entry.key, &mut extracted), HL_RUNTIME_OK);
        let zero = HlCraneliftValue::number(0.0);
        let ninety_nine = HlCraneliftValue::number(99.0);
        assert_eq!(hl_cranelift_array_set(context, &extracted, &zero, &ninety_nine), HL_RUNTIME_OK);
        let mut original = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_get(context, &map, &entry.key, &mut original), HL_RUNTIME_OK);
        let mut original_first = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_get(context, &original, &zero, &mut original_first), HL_RUNTIME_OK);
        assert_eq!(original_first.as_number(), Some(1.0));
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn map_insert_respects_heap_budget_without_partial_mutation() {
        let budget = size_of::<Vec<(HlCraneliftValue, HlCraneliftValue)>>() as u64;
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10, budget, &mut context), HL_RUNTIME_OK);
        let mut map = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_new(context, core::ptr::null(), 0, &mut map), HL_RUNTIME_OK);
        let key = HlCraneliftValue::number(1.0);
        let value = HlCraneliftValue::number(2.0);
        assert_eq!(hl_cranelift_map_set(context, &map, &key, &value), HL_RUNTIME_RESOURCE_LIMIT);
        let context_ref = unsafe { &*context };
        assert_eq!(context_ref.maps[0].len(), 0);
        assert_eq!(context_ref.heap_bytes, budget);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn filesystem_runtime_reuses_shared_permission_and_exclusive_write_contract() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!("hacklang-cranelift-fs-{}-{id}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("value.txt").to_string_lossy().into_owned();
        let content = "Hola ñ — 世界";
        fn make_string(context: *mut HlCraneliftContext, text: &str) -> HlCraneliftValue {
            let bytes = text.as_bytes();
            let mut value = HlCraneliftValue::boolean(false);
            assert_eq!(hl_cranelift_string_new(context, bytes.as_ptr(), bytes.len(), &mut value), HL_RUNTIME_OK);
            value
        }

        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 32_768, &mut context), HL_RUNTIME_OK);
        let path_value = make_string(context, &path);
        let content_value = make_string(context, content);
        let content_bytes = content.as_bytes();

        let mut write_result = HlCraneliftValue::boolean(false);
        assert_eq!(fs_write_with_permission(unsafe { &mut *context }, &path_value, &content_value, &mut write_result, true), HL_RUNTIME_OK);
        assert_eq!(write_result, HlCraneliftValue::boolean(true));

        let mut read_result = HlCraneliftValue::boolean(false);
        assert_eq!(fs_read_with_permission(unsafe { &mut *context }, &path_value, &mut read_result, true), HL_RUNTIME_OK);
        let mut output = [0u8; 64];
        let mut length = 0usize;
        assert_eq!(hl_cranelift_string_copy(context, &read_result, output.as_mut_ptr(), output.len(), &mut length), HL_RUNTIME_OK);
        assert_eq!(&output[..length], content_bytes);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);

        let mut denied_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut denied_context), HL_RUNTIME_OK);
        let denied_path = make_string(denied_context, &path);
        let mut untouched = HlCraneliftValue::number(99.0);
        assert_eq!(fs_read_with_permission(unsafe { &mut *denied_context }, &denied_path, &mut untouched, false), HL_RUNTIME_PERMISSION_DENIED);
        assert_eq!(untouched, HlCraneliftValue::number(99.0));
        assert_eq!(hl_cranelift_context_destroy(denied_context), HL_RUNTIME_OK);

        let mut overwrite_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut overwrite_context), HL_RUNTIME_OK);
        let overwrite_path = make_string(overwrite_context, &path);
        let overwrite_content = make_string(overwrite_context, content);
        let mut untouched_write = HlCraneliftValue::boolean(false);
        assert_eq!(fs_write_with_permission(unsafe { &mut *overwrite_context }, &overwrite_path, &overwrite_content, &mut untouched_write, true), HL_RUNTIME_IO_ERROR);
        assert_eq!(untouched_write, HlCraneliftValue::boolean(false));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Hola ñ — 世界");
        assert_eq!(hl_cranelift_context_destroy(overwrite_context), HL_RUNTIME_OK);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn io_read_line_runtime_uses_shared_contract_and_preserves_output_on_eof() {
        use std::io::Cursor;
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut context), HL_RUNTIME_OK);
        let mut output = HlCraneliftValue::number(99.0);
        assert_eq!(io_read_line_with_reader(unsafe { &mut *context }, &mut Cursor::new(b"hola\r\n"), &mut output), HL_RUNTIME_OK);
        assert_eq!(output.tag, HL_VALUE_STRING);
        let mut bytes = [0u8; 16];
        let mut length = 0usize;
        assert_eq!(hl_cranelift_string_copy(context, &output, bytes.as_mut_ptr(), bytes.len(), &mut length), HL_RUNTIME_OK);
        assert_eq!(&bytes[..length], b"hola");
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);

        let mut eof_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut eof_context), HL_RUNTIME_OK);
        let mut untouched = HlCraneliftValue::number(99.0);
        assert_eq!(io_read_line_with_reader(unsafe { &mut *eof_context }, &mut Cursor::new([]), &mut untouched), HL_RUNTIME_END_OF_INPUT);
        assert_eq!(untouched, HlCraneliftValue::number(99.0));
        assert_eq!(hl_cranelift_context_destroy(eof_context), HL_RUNTIME_OK);
    }

    #[test]
    fn print_runtime_formats_nested_arrays_and_maps_like_evaluator_debug() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 32_768, &mut context), HL_RUNTIME_OK);
        let text = b"x";
        let mut string = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, text.as_ptr(), text.len(), &mut string), HL_RUNTIME_OK);
        let items = [HlCraneliftValue::number(1.0), HlCraneliftValue::boolean(true), string];
        let mut array = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_array_new(context, items.as_ptr(), items.len(), &mut array), HL_RUNTIME_OK);
        let key_bytes = b"k";
        let mut key = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, key_bytes.as_ptr(), key_bytes.len(), &mut key), HL_RUNTIME_OK);
        let entries = [HlCraneliftMapEntry { key, value: array }];
        let mut map = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_map_new(context, entries.as_ptr(), entries.len(), &mut map), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_print(context, &array), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_print(context, &map), HL_RUNTIME_OK);
        let mut output = [0u8; 512];
        let mut length = 0usize;
        assert_eq!(hl_cranelift_context_output_copy(context, output.as_mut_ptr(), output.len(), &mut length), HL_RUNTIME_OK);
        assert_eq!(
            &output[..length],
            b"Array([Number(1.0), Bool(true), String(\"x\")])\nMap([(String(\"k\"), Array([Number(1.0), Bool(true), String(\"x\")]))])\n"
        );
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn print_runtime_buffers_scalars_and_utf8_strings() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 8192, &mut context), HL_RUNTIME_OK);
        let number = HlCraneliftValue::number(12.5);
        let boolean = HlCraneliftValue::boolean(false);
        let text = "aé🙂".as_bytes();
        let mut string = HlCraneliftValue::boolean(false);
        assert_eq!(hl_cranelift_string_new(context, text.as_ptr(), text.len(), &mut string), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_print(context, &number), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_print(context, &boolean), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_print(context, &string), HL_RUNTIME_OK);
        let mut output = [0u8; 64];
        let mut length = 0usize;
        assert_eq!(hl_cranelift_context_output_copy(context, output.as_mut_ptr(), output.len(), &mut length), HL_RUNTIME_OK);
        assert_eq!(&output[..length], "12.5\nfalse\naé🙂\n".as_bytes());
        assert_eq!(hl_cranelift_context_output_clear(context), HL_RUNTIME_OK);
        assert_eq!(hl_cranelift_context_output_copy(context, output.as_mut_ptr(), output.len(), &mut length), HL_RUNTIME_OK);
        assert_eq!(length, 0);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn repeated_aggregate_allocations_stay_bounded_and_failure_atomic() {
        const HEAP_BUDGET: u64 = 32 * 1024;
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10_000, HEAP_BUDGET, &mut context), HL_RUNTIME_OK);

        let key = HlCraneliftValue::number(7.0);
        let value = HlCraneliftValue::boolean(true);
        let entry = HlCraneliftMapEntry { key, value };
        let array_items = [HlCraneliftValue::number(1.0), value, HlCraneliftValue::number(3.0)];
        let mut successful_arrays = 0usize;
        let mut successful_maps = 0usize;
        let mut failed = false;

        for _ in 0..1_000 {
            let mut array = HlCraneliftValue::number(99.0);
            let array_status = hl_cranelift_array_new(context, array_items.as_ptr(), array_items.len(), &mut array);
            if array_status == HL_RUNTIME_RESOURCE_LIMIT {
                assert_eq!(array, HlCraneliftValue::number(99.0));
                failed = true;
                break;
            }
            assert_eq!(array_status, HL_RUNTIME_OK);
            successful_arrays += 1;
            let mut length = 0usize;
            assert_eq!(hl_cranelift_array_len(context, &array, &mut length), HL_RUNTIME_OK);
            assert_eq!(length, array_items.len());

            let mut map = HlCraneliftValue::number(88.0);
            let map_status = hl_cranelift_map_new(context, &entry, 1, &mut map);
            if map_status == HL_RUNTIME_RESOURCE_LIMIT {
                assert_eq!(map, HlCraneliftValue::number(88.0));
                failed = true;
                break;
            }
            assert_eq!(map_status, HL_RUNTIME_OK);
            successful_maps += 1;
            let mut found = HlCraneliftValue::number(77.0);
            assert_eq!(hl_cranelift_map_get(context, &map, &key, &mut found), HL_RUNTIME_OK);
            assert_eq!(found, value);

            let context_ref = unsafe { &*context };
            assert!(context_ref.heap_bytes <= HEAP_BUDGET);
            assert_eq!(context_ref.error_code, HL_RUNTIME_OK);
        }

        assert!(failed, "bounded heap budget was never exhausted");
        assert!(successful_arrays > 0);
        assert!(successful_maps > 0);
        let context_ref = unsafe { &*context };
        assert!(context_ref.heap_bytes <= HEAP_BUDGET);
        assert_eq!(context_ref.error_code, HL_RUNTIME_RESOURCE_LIMIT);
        let allocated_arrays = context_ref.arrays.len();
        let allocated_maps = context_ref.maps.len();
        assert_eq!(allocated_arrays, successful_arrays);
        assert_eq!(allocated_maps, successful_maps);

        let mut message = [0u8; 128];
        let mut length = 0usize;
        let mut error_code = HL_RUNTIME_OK;
        assert_eq!(
            hl_cranelift_context_last_error(context, message.as_mut_ptr(), message.len(), &mut length, &mut error_code),
            HL_RUNTIME_OK
        );
        assert_eq!(error_code, HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(&message[..length], b"runtime aggregate heap budget exceeded");
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn nested_clone_depth_limit_rolls_back_partial_allocations() {
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 1_000_000, &mut context), HL_RUNTIME_OK);

        // Build a deep, valid handle chain directly in the private test context.
        // This isolates the clone recursion guard from the cost of repeatedly
        // deep-copying the chain through the public constructor.
        let mut nested = HlCraneliftValue::number(1.0);
        for _ in 0..=256 {
            let handle = unsafe { &mut *context };
            let index = handle.arrays.len() + 1;
            handle.arrays.push(vec![nested]);
            handle.heap_bytes += (size_of::<Vec<HlCraneliftValue>>() + size_of::<HlCraneliftValue>()) as u64;
            nested = HlCraneliftValue { tag: HL_VALUE_ARRAY, flags: 0, payload: index as u64 };
        }

        let before_arrays = unsafe { (&*context).arrays.len() };
        let before_heap = unsafe { (&*context).heap_bytes };
        let mut output = HlCraneliftValue::boolean(true);
        assert_eq!(hl_cranelift_array_clone(context, &nested, &mut output), HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(output, HlCraneliftValue::boolean(true));
        let context_ref = unsafe { &*context };
        assert_eq!(context_ref.arrays.len(), before_arrays);
        assert_eq!(context_ref.heap_bytes, before_heap);
        assert_eq!(hl_cranelift_context_destroy(context), HL_RUNTIME_OK);
    }

    #[test]
    fn print_enforces_output_and_recursion_budgets_without_partial_output() {
        let mut output_context = core::ptr::null_mut();
        assert_eq!(
            hl_cranelift_context_create(10, (HL_RUNTIME_MAX_OUTPUT_BYTES as u64) * 2, &mut output_context),
            HL_RUNTIME_OK
        );
        let large_text = vec![b'x'; HL_RUNTIME_MAX_OUTPUT_BYTES];
        let mut large_string = HlCraneliftValue::boolean(false);
        assert_eq!(
            hl_cranelift_string_new(
                output_context,
                large_text.as_ptr(),
                large_text.len(),
                &mut large_string
            ),
            HL_RUNTIME_OK
        );
        assert_eq!(hl_cranelift_print(output_context, &large_string), HL_RUNTIME_RESOURCE_LIMIT);
        let output_context_ref = unsafe { &*output_context };
        assert!(output_context_ref.output.is_empty());
        assert_eq!(output_context_ref.error_code, HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(hl_cranelift_context_destroy(output_context), HL_RUNTIME_OK);

        let mut nested_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(10, 65_536, &mut nested_context), HL_RUNTIME_OK);
        let mut nested = HlCraneliftValue::number(1.0);
        for _ in 0..=256 {
            let context = unsafe { &mut *nested_context };
            let handle = context.arrays.len() + 1;
            context.arrays.push(vec![nested]);
            context.heap_bytes += (size_of::<Vec<HlCraneliftValue>>() + size_of::<HlCraneliftValue>()) as u64;
            nested = HlCraneliftValue { tag: HL_VALUE_ARRAY, flags: 0, payload: handle as u64 };
        }
        assert_eq!(hl_cranelift_print(nested_context, &nested), HL_RUNTIME_RESOURCE_LIMIT);
        assert!(unsafe { &*nested_context }.output.is_empty());
        assert_eq!(hl_cranelift_context_destroy(nested_context), HL_RUNTIME_OK);
    }

    #[test]
    fn null_pointers_are_reported_without_mutation() {
        let mut output = 55;
        assert_eq!(hl_cranelift_value_truthy(core::ptr::null(), &mut output), HL_RUNTIME_NULL_POINTER);
        assert_eq!(output, 55);
    }
}
