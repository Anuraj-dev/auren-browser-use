//! Wire formats: native messaging frames (u32 native-endian length + JSON) and NDJSON lines.

use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

/// Chrome refuses messages from a host over 1 MiB.
pub const MAX_TO_BROWSER: usize = 1024 * 1024;
/// Chrome sends at most 64 MiB to a host; sockets carry screenshots of that order too.
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// One native messaging frame, or None at a clean end of stream.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Value>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated frame header")),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let n = u32::from_ne_bytes(len) as usize;
    if n > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame of {n} bytes")));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_frame(w: &mut impl Write, v: &Value) -> io::Result<()> {
    let buf = serde_json::to_vec(v)?;
    if buf.len() > MAX_TO_BROWSER {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "message over 1 MiB"));
    }
    w.write_all(&(buf.len() as u32).to_ne_bytes())?;
    w.write_all(&buf)?;
    w.flush()
}

/// One NDJSON line, or None at end of stream. A line over `max` bytes is an error.
pub fn read_line(r: &mut impl BufRead, max: usize) -> io::Result<Option<Value>> {
    let mut buf = Vec::new();
    let n = r.take(max as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
    }
    serde_json::from_slice(&buf).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_line(w: &mut impl Write, v: &Value) -> io::Result<()> {
    let mut buf = serde_json::to_vec(v)?;
    buf.push(b'\n');
    w.write_all(&buf)?;
    w.flush()
}

pub fn error(id: &Value, code: &str, message: impl Into<String>) -> Value {
    serde_json::json!({"id": id, "error": {"code": code, "message": message.into()}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &json!({"a": 1})).unwrap();
        write_frame(&mut buf, &json!("é")).unwrap();
        let mut r = &buf[..];
        assert_eq!(read_frame(&mut r).unwrap(), Some(json!({"a": 1})));
        assert_eq!(read_frame(&mut r).unwrap(), Some(json!("é")));
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn truncated_header_is_an_error() {
        assert!(read_frame(&mut &[1u8, 0][..]).is_err());
        assert_eq!(read_frame(&mut &[][..]).unwrap(), None);
    }

    #[test]
    fn big_frames_refused() {
        let big = json!("x".repeat(MAX_TO_BROWSER));
        assert!(write_frame(&mut Vec::new(), &big).is_err());
    }

    #[test]
    fn lines_round_trip() {
        let mut buf = Vec::new();
        write_line(&mut buf, &json!({"id": 1})).unwrap();
        write_line(&mut buf, &json!({"id": 2})).unwrap();
        let mut r = io::BufReader::new(&buf[..]);
        assert_eq!(read_line(&mut r, MAX_MESSAGE).unwrap(), Some(json!({"id": 1})));
        assert_eq!(read_line(&mut r, MAX_MESSAGE).unwrap(), Some(json!({"id": 2})));
        assert_eq!(read_line(&mut r, MAX_MESSAGE).unwrap(), None);
    }
}
