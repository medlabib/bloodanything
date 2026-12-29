//! Minimal zero-dependency RFC 8259 JSON parser/encoder for `spotctl-orig`.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum JVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<JVal>),
    Obj(HashMap<String, JVal>),
}

impl JVal {
    pub fn as_obj(&self) -> Option<&HashMap<String, JVal>> {
        match self {
            JVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&[JVal]> {
        match self {
            JVal::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JVal::Int(i) if *i >= 0 => Some(*i as u64),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JVal::Int(i) => Some(*i),
            _ => None,
        }
    }
}

pub fn parse(input: &str) -> Result<JVal, &'static str> {
    let mut p = Parser {
        b: input.as_bytes(),
        pos: 0,
    };
    p.ws();
    let v = p.val(0)?;
    p.ws();
    if p.pos != p.b.len() {
        return Err("trailing characters in JSON");
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.pos < self.b.len() {
            match self.b[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn expect(&mut self, lit: &[u8]) -> Result<(), &'static str> {
        if self.b[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err("invalid JSON literal")
        }
    }

    fn val(&mut self, depth: usize) -> Result<JVal, &'static str> {
        if depth > 64 {
            return Err("JSON nesting too deep");
        }
        self.ws();
        match self.peek().ok_or("unexpected EOF")? {
            b'n' => {
                self.expect(b"null")?;
                Ok(JVal::Null)
            }
            b't' => {
                self.expect(b"true")?;
                Ok(JVal::Bool(true))
            }
            b'f' => {
                self.expect(b"false")?;
                Ok(JVal::Bool(false))
            }
            b'"' => Ok(JVal::Str(self.string()?)),
            b'[' => self.array(depth + 1),
            b'{' => self.object(depth + 1),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err("unexpected JSON token"),
        }
    }

    fn string(&mut self) -> Result<String, &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected quote");
        }
        self.pos += 1;
        let start = self.pos;
        // Fast path for unescaped ASCII/UTF-8 strings
        let mut scan = start;
        while scan < self.b.len() {
            let c = self.b[scan];
            if c == b'"' {
                let s = std::str::from_utf8(&self.b[start..scan]).map_err(|_| "invalid utf8")?;
                self.pos = scan + 1;
                return Ok(s.to_string());
            }
            if c == b'\\' || c < 0x20 {
                break;
            }
            scan += 1;
        }
        let mut out = String::with_capacity(scan - start + 8);
        if scan > start {
            out.push_str(std::str::from_utf8(&self.b[start..scan]).map_err(|_| "invalid utf8")?);
        }
        self.pos = scan;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            self.pos += 1;
            if c == b'"' {
                return Ok(out);
            }
            if c < 0x20 {
                return Err("control char in string");
            }
            if c == b'\\' {
                let esc = *self.b.get(self.pos).ok_or("unterminated escape")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let cp = self.hex4()?;
                        if (0xD800..=0xDBFF).contains(&cp) {
                            if self.b[self.pos..].starts_with(b"\\u") {
                                self.pos += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err("bad surrogate pair");
                                }
                                let full =
                                    0x10000 + (((cp - 0xD800) as u32) << 10) + ((lo - 0xDC00) as u32);
                                out.push(char::from_u32(full).ok_or("bad unicode scalar")?);
                            } else {
                                return Err("unpaired high surrogate");
                            }
                        } else {
                            out.push(char::from_u32(cp as u32).ok_or("bad unicode scalar")?);
                        }
                    }
                    _ => return Err("invalid escape"),
                }
            } else if c < 0x80 {
                out.push(c as char);
            } else {
                let ch_start = self.pos - 1;
                let s = std::str::from_utf8(&self.b[ch_start..]);
                let rem = match s {
                    Ok(valid) => valid,
                    Err(e) => {
                        let ok = e.valid_up_to();
                        if ok == 0 {
                            return Err("invalid utf8");
                        }
                        std::str::from_utf8(&self.b[ch_start..ch_start + ok])
                            .map_err(|_| "invalid utf8")?
                    }
                };
                let ch = rem.chars().next().ok_or("invalid utf8")?;
                out.push(ch);
                self.pos = ch_start + ch.len_utf8();
            }
        }
        Err("unterminated string")
    }

    fn hex4(&mut self) -> Result<u16, &'static str> {
        if self.pos + 4 > self.b.len() {
            return Err("short unicode escape");
        }
        let mut v = 0u16;
        for _ in 0..4 {
            let c = self.b[self.pos];
            self.pos += 1;
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u16,
                b'a'..=b'f' => (c - b'a' + 10) as u16,
                b'A'..=b'F' => (c - b'A' + 10) as u16,
                _ => return Err("invalid hex escape"),
            };
            v = (v << 4) | d;
        }
        Ok(v)
    }

    fn number(&mut self) -> Result<JVal, &'static str> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let dstart = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == dstart {
            return Err("invalid number");
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            let fstart = self.pos;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == fstart {
                return Err("invalid fractional number");
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let estart = self.pos;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == estart {
                return Err("invalid exponent");
            }
        }
        let slice = std::str::from_utf8(&self.b[start..self.pos]).map_err(|_| "invalid number")?;
        if is_float {
            Ok(JVal::Float(slice.parse().map_err(|_| "invalid float")?))
        } else if let Ok(i) = slice.parse::<i64>() {
            Ok(JVal::Int(i))
        } else {
            Ok(JVal::Float(slice.parse().map_err(|_| "invalid number")?))
        }
    }

    fn array(&mut self, depth: usize) -> Result<JVal, &'static str> {
        self.pos += 1;
        let mut arr = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JVal::Arr(arr));
        }
        loop {
            arr.push(self.val(depth)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JVal::Arr(arr));
                }
                _ => return Err("expected ',' or ']'"),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<JVal, &'static str> {
        self.pos += 1;
        let mut map = HashMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JVal::Obj(map));
        }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err("expected ':'");
            }
            self.pos += 1;
            let v = self.val(depth)?;
            map.insert(k, v);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JVal::Obj(map));
                }
                _ => return Err("expected ',' or '}'"),
            }
        }
    }
}

pub fn push_quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
