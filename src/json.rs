//! Minimal dependency-free JSON parser.
use std::collections::HashMap;

pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(HashMap<String, Json>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.get(key),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }
}

pub fn parse_json(input: &str) -> Option<Json> {
    let mut p = Parser {
        b: input.as_bytes(),
        i: 0,
    };
    let v = p.value(0)?;
    p.ws();
    if p.i != p.b.len() {
        return None;
    }
    Some(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > 64 {
            return None;
        }
        self.ws();
        let &ch = self.b.get(self.i)?;
        match ch {
            b'{' => self.obj(depth + 1),
            b'[' => self.arr(depth + 1),
            b'"' => self.string().map(Json::Str),
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(Json::Bool(true))
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(Json::Bool(false))
            }
            b'n' if self.b[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(Json::Null)
            }
            b'-' | b'0'..=b'9' => self.number().map(Json::Num),
            _ => None,
        }
    }

    fn obj(&mut self, depth: usize) -> Option<Json> {
        self.i += 1; // '{'
        let mut map = HashMap::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Some(Json::Obj(map));
        }
        loop {
            self.ws();
            if self.b.get(self.i) != Some(&b'"') {
                return None;
            }
            let key = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') {
                return None;
            }
            self.i += 1;
            let val = self.value(depth)?;
            map.insert(key, val);
            self.ws();
            match self.b.get(self.i) {
                Some(&b',') => self.i += 1,
                Some(&b'}') => {
                    self.i += 1;
                    return Some(Json::Obj(map));
                }
                _ => return None,
            }
        }
    }

    fn arr(&mut self, depth: usize) -> Option<Json> {
        self.i += 1; // '['
        let mut out = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Some(Json::Arr(out));
        }
        loop {
            let val = self.value(depth)?;
            out.push(val);
            self.ws();
            match self.b.get(self.i) {
                Some(&b',') => self.i += 1,
                Some(&b']') => {
                    self.i += 1;
                    return Some(Json::Arr(out));
                }
                _ => return None,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        self.i += 1; // '"'
        let mut out = String::new();
        while self.i < self.b.len() {
            let start = self.i;
            while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                self.i += 1;
            }
            if self.i > start {
                out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
            }
            let &ch = self.b.get(self.i)?;
            if ch == b'"' {
                self.i += 1;
                return Some(out);
            }
            // Escape sequence
            self.i += 1;
            let &esc = self.b.get(self.i)?;
            self.i += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000C}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let hex = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                    let code = u32::from_str_radix(hex, 16).ok()?;
                    self.i += 4;
                    if (0xD800..=0xDBFF).contains(&code) {
                        // Decode UTF-16 surrogate pair.
                        if self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                            let lo_hex = std::str::from_utf8(self.b.get(self.i + 2..self.i + 6)?).ok()?;
                            let lo = u32::from_str_radix(lo_hex, 16).ok()?;
                            if (0xDC00..=0xDFFF).contains(&lo) {
                                self.i += 6;
                                let scalar = 0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00);
                                if let Some(c) = char::from_u32(scalar) {
                                    out.push(c);
                                }
                            }
                        }
                    } else if let Some(c) = char::from_u32(code) {
                        out.push(c);
                    }
                }
                _ => return None,
            }
        }
        None
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.i;
        while self.i < self.b.len()
            && matches!(
                self.b[self.i],
                b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
            )
        {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f64>().ok()
    }
}
