//! Strict JSON wire handling and canonical encoding.

use serde_json::Value;

use crate::{Error, Result};

const MAX_INPUT_BYTES: usize = 65_536;
pub(crate) const MAX_PERSISTED_BYTES: usize = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

/// Parse UTF-8 JSON rejecting duplicate keys (recursively) and floats.
///
/// Integers must fit in `u64` (negative integers are also rejected since the
/// stage-1 wire form only carries unsigned counters and closed records).
pub fn parse_json_strict(bytes: &[u8]) -> Result<Value> {
    parse_json_with_limit(bytes, MAX_INPUT_BYTES)
}

/// Parse strict JSON stored in the runtime's internal persistence records.
/// External input continues to use `parse_json_strict` and its smaller limit.
pub(crate) fn parse_json_persisted(bytes: &[u8]) -> Result<Value> {
    parse_json_with_limit(bytes, MAX_PERSISTED_BYTES)
}

pub(crate) fn ensure_persisted_len(len: usize) -> Result<()> {
    if len > MAX_PERSISTED_BYTES {
        return Err(Error::new("LIMIT_REACHED"));
    }
    Ok(())
}

fn parse_json_with_limit(bytes: &[u8], max_bytes: usize) -> Result<Value> {
    if bytes.len() > max_bytes {
        return Err(Error::new("LIMIT_REACHED"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::new("INVALID_JSON"))?;
    let mut p = StrictParser::new(text);
    let value = p.parse_value(0)?;
    p.skip_ws();
    if !p.at_end() {
        return Err(Error::new("INVALID_JSON"));
    }
    Ok(value)
}

/// Canonical byte encoding: sorted keys (UTF-16 code-unit order), no
/// whitespace, ordered arrays unchanged.
pub fn canonical_json(value: &Value) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_canonical(value, &mut out)?;
    Ok(out)
}

/// Parse a canonical decimal counter string: `0` or `[1-9][0-9]*`, <= u64::MAX.
pub fn parse_counter(s: &str) -> Result<u64> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return Err(Error::new("INVALID_COUNTER"));
    }
    if bytes[0] == b'0' {
        if bytes.len() == 1 {
            return Ok(0);
        }
        return Err(Error::new("INVALID_COUNTER"));
    }
    if !(b'1'..=b'9').contains(&bytes[0]) {
        return Err(Error::new("INVALID_COUNTER"));
    }
    let mut acc: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return Err(Error::new("INVALID_COUNTER"));
        }
        let d = (b - b'0') as u64;
        acc = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add(d))
            .ok_or_else(|| Error::new("OVERFLOW"))?;
    }
    Ok(acc)
}

fn write_canonical(value: &Value, out: &mut Vec<u8>) -> Result<()> {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                out.extend_from_slice(u.to_string().as_bytes());
            } else if let Some(i) = n.as_i64() {
                out.extend_from_slice(i.to_string().as_bytes());
            } else {
                return Err(Error::new("NONINTEGER_JSON"));
            }
        }
        Value::String(s) => write_json_string(s, out),
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| {
                let a: Vec<u16> = a.encode_utf16().collect();
                let b: Vec<u16> = b.encode_utf16().collect();
                a.cmp(&b)
            });
            out.push(b'{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_json_string(k, out);
                out.push(b':');
                if let Some(v) = map.get(k.as_str()) {
                    write_canonical(v, out)?;
                }
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn write_json_string(s: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for c in s.chars() {
        match c {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            '\u{08}' => out.extend_from_slice(b"\\b"),
            '\u{0c}' => out.extend_from_slice(b"\\f"),
            c if (c as u32) < 0x20 => {
                let esc = format!("\\u{:04x}", c as u32);
                out.extend_from_slice(esc.as_bytes());
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
}

struct StrictParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> StrictParser<'a> {
    fn new(text: &'a str) -> Self {
        StrictParser {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, b: u8) -> Result<()> {
        if self.peek() == Some(b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::new("INVALID_JSON"))
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            return Err(Error::new("LIMIT_REACHED"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => {
                let s = self.parse_string()?;
                Ok(Value::String(s))
            }
            Some(b't') => self.parse_lit(b"true", Value::Bool(true)),
            Some(b'f') => self.parse_lit(b"false", Value::Bool(false)),
            Some(b'n') => self.parse_lit(b"null", Value::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            _ => Err(Error::new("INVALID_JSON")),
        }
    }

    fn parse_lit(&mut self, lit: &[u8], value: Value) -> Result<Value> {
        if self.bytes.len() - self.pos < lit.len() {
            return Err(Error::new("INVALID_JSON"));
        }
        if &self.bytes[self.pos..self.pos + lit.len()] == lit {
            self.pos += lit.len();
            Ok(value)
        } else {
            Err(Error::new("INVALID_JSON"))
        }
    }

    fn parse_number(&mut self) -> Result<Value> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            // Negative integers are not part of the closed stage-1 wire form.
            return Err(Error::new("INVALID_JSON"));
        }
        if self.peek() == Some(b'0') {
            self.pos += 1;
            if let Some(b) = self.peek()
                && b.is_ascii_digit()
            {
                return Err(Error::new("INVALID_JSON"));
            }
        } else if matches!(self.peek(), Some(b'1'..=b'9')) {
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        } else {
            return Err(Error::new("INVALID_JSON"));
        }
        if let Some(b) = self.peek()
            && (b == b'.' || b == b'e' || b == b'E')
        {
            return Err(Error::new("FLOAT_JSON"));
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::new("INVALID_JSON"))?;
        let n: u64 = text.parse().map_err(|_| Error::new("OVERFLOW"))?;
        Ok(Value::Number(serde_json::Number::from(n)))
    }

    fn parse_string(&mut self) -> Result<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let b = self.peek().ok_or_else(|| Error::new("INVALID_JSON"))?;
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.peek().ok_or_else(|| Error::new("INVALID_JSON"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let cp = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&cp) {
                                self.expect(b'\\')?;
                                self.expect(b'u')?;
                                let lo = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(Error::new("INVALID_JSON"));
                                }
                                let c =
                                    0x10000 + (((cp - 0xD800) as u32) << 10) + (lo - 0xDC00) as u32;
                                let ch =
                                    char::from_u32(c).ok_or_else(|| Error::new("INVALID_JSON"))?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&cp) {
                                return Err(Error::new("INVALID_JSON"));
                            } else {
                                let ch = char::from_u32(cp as u32)
                                    .ok_or_else(|| Error::new("INVALID_JSON"))?;
                                out.push(ch);
                            }
                        }
                        _ => return Err(Error::new("INVALID_JSON")),
                    }
                }
                b if b < 0x20 => return Err(Error::new("INVALID_JSON")),
                _ => {
                    // Copy one UTF-8 scalar; input came from a validated &str.
                    let rest = std::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|_| Error::new("INVALID_JSON"))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| Error::new("INVALID_JSON"))?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16> {
        if self.pos + 4 > self.bytes.len() {
            return Err(Error::new("INVALID_JSON"));
        }
        let slice = &self.bytes[self.pos..self.pos + 4];
        if !slice.iter().all(u8::is_ascii_hexdigit) {
            return Err(Error::new("INVALID_JSON"));
        }
        let text = std::str::from_utf8(slice).map_err(|_| Error::new("INVALID_JSON"))?;
        let v = u16::from_str_radix(text, 16).map_err(|_| Error::new("INVALID_JSON"))?;
        self.pos += 4;
        Ok(v)
    }

    fn parse_array(&mut self, depth: usize) -> Result<Value> {
        if depth >= MAX_DEPTH {
            return Err(Error::new("LIMIT_REACHED"));
        }
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            let v = self.parse_value(depth + 1)?;
            items.push(v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(Error::new("INVALID_JSON")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<Value> {
        if depth >= MAX_DEPTH {
            return Err(Error::new("LIMIT_REACHED"));
        }
        self.expect(b'{')?;
        let mut map = serde_json::Map::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if map.contains_key(&key) {
                return Err(Error::new("DUPLICATE_KEY"));
            }
            self.skip_ws();
            self.expect(b':')?;
            let value = self.parse_value(depth + 1)?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Object(map));
                }
                _ => return Err(Error::new("INVALID_JSON")),
            }
        }
    }
}
