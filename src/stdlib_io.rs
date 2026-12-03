use std::io::{BufRead, Read};

pub const MAX_INPUT_LINE_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum ReadLineError {
    Io(std::io::Error),
    Eof,
    TooLong,
    InvalidUtf8,
}

/// Read one bounded UTF-8 line, accepting LF, CRLF and a final line without LF.
/// The same implementation is shared by the interpreter and standalone runtime.
pub fn read_line<R: BufRead>(reader: &mut R) -> Result<String, ReadLineError> {
    let mut bytes = Vec::new();
    let mut limited = reader.take((MAX_INPUT_LINE_BYTES + 3) as u64);
    let count = limited.read_until(b'\n', &mut bytes).map_err(ReadLineError::Io)?;
    if count == 0 { return Err(ReadLineError::Eof); }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') { bytes.pop(); }
    }
    if bytes.len() > MAX_INPUT_LINE_BYTES { return Err(ReadLineError::TooLong); }
    String::from_utf8(bytes).map_err(|_| ReadLineError::InvalidUtf8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_lf_crlf_empty_and_final_unterminated_lines() {
        for (input, expected) in [
            (&b"hello\n"[..], "hello"),
            (&b"hello\r\n"[..], "hello"),
            (&b"\n"[..], ""),
            (&b"last line"[..], "last line"),
            (&b"line with CR\r"[..], "line with CR\r"),
        ] {
            assert_eq!(read_line(&mut Cursor::new(input)).unwrap(), expected);
        }
    }

    #[test]
    fn distinguishes_eof_invalid_utf8_and_oversized_lines() {
        assert!(matches!(read_line(&mut Cursor::new([])), Err(ReadLineError::Eof)));
        assert!(matches!(read_line(&mut Cursor::new([0xff])), Err(ReadLineError::InvalidUtf8)));
        let oversized = vec![b'x'; MAX_INPUT_LINE_BYTES + 1];
        assert!(matches!(read_line(&mut Cursor::new(oversized)), Err(ReadLineError::TooLong)));
        let maximum = vec![b'x'; MAX_INPUT_LINE_BYTES];
        assert_eq!(read_line(&mut Cursor::new(maximum)).unwrap().len(), MAX_INPUT_LINE_BYTES);
    }
}
