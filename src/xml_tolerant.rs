//! Lenient hand-written XML parser tolerant of Noita's malformed tags and unescaped attributes.

use std::fmt;
use std::fs;
use std::path::Path;

/// XML parse or file read error carrying a human-readable message.
#[derive(Debug, Clone)]
pub struct XmlError {
    pub message: String,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for XmlError {}

/// Single parsed XML element preserving attribute insertion order, source line number, and children.
#[derive(Debug, Clone)]
pub struct XmlElement {
    pub tag: String,
    pub line: usize,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlElement>,
}

impl XmlElement {
    /// Looks up the value of attribute `key` if present on this element.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            text,
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.text[self.pos..].starts_with(pat)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn advance_char(&mut self) {
        if self.pos >= self.bytes.len() {
            return;
        }
        if let Some(ch) = self.text[self.pos..].chars().next() {
            self.pos += ch.len_utf8();
        } else {
            self.pos = self.bytes.len();
        }
    }

    fn line_of(&self, offset: usize) -> usize {
        let clamped = offset.min(self.bytes.len());
        self.bytes[..clamped].iter().filter(|&&b| b == b'\n').count() + 1
    }

    fn try_skip_comment(&mut self) -> bool {
        if !self.starts_with("<!--") {
            return false;
        }
        if let Some(rel) = self.text[self.pos + 4..].find("-->") {
            self.pos += 4 + rel + 3;
        } else {
            self.pos = self.bytes.len();
        }
        true
    }

    fn read_name(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':') {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn read_value(&mut self) -> String {
        if self.is_eof() {
            return String::new();
        }
        let quote = self.bytes[self.pos];
        if quote == b'"' || quote == b'\'' {
            self.pos += 1;
            let start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                self.pos += 1;
            }
            let val = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
            if self.pos < self.bytes.len() {
                self.pos += 1;
            }
            return val;
        }
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b'>' || b == b'<' {
                break;
            }
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }
}

pub fn parse_file(path: &Path) -> Result<XmlElement, XmlError> {
    let raw = fs::read(path).map_err(|e| XmlError {
        message: format!("{}: {e}", path.display()),
    })?;
    let text = String::from_utf8_lossy(&raw);
    parse_string(&text, &path.display().to_string())
}

pub fn parse_string(text: &str, source: &str) -> Result<XmlElement, XmlError> {
    let mut reader = Reader::new(text);
    let mut roots: Vec<XmlElement> = Vec::new();
    let mut stack: Vec<XmlElement> = Vec::new();

    while !reader.is_eof() {
        let Some(rel_lt) = reader.text[reader.pos..].find('<') else {
            break;
        };
        reader.pos += rel_lt;

        if reader.try_skip_comment() {
            continue;
        }
        if reader.starts_with("<?") {
            if let Some(end) = reader.text[reader.pos + 2..].find("?>") {
                reader.pos += 2 + end + 2;
            } else {
                reader.pos = reader.bytes.len();
            }
            continue;
        }
        if reader.starts_with("<!") {
            if let Some(end) = reader.text[reader.pos + 2..].find('>') {
                reader.pos += 2 + end + 1;
            } else {
                reader.pos = reader.bytes.len();
            }
            continue;
        }
        if reader.starts_with("</") {
            reader.pos += 2;
            let name = reader.read_name();
            if let Some(end) = reader.text[reader.pos..].find('>') {
                reader.pos += end + 1;
            } else {
                reader.pos = reader.bytes.len();
            }
            if let Some(idx) = stack.iter().rposition(|el| el.tag == name) {
                while stack.len() > idx {
                    let finished = stack.pop().unwrap();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(finished);
                    } else {
                        roots.push(finished);
                    }
                }
            }
            continue;
        }

        reader.pos += 1;
        let line = reader.line_of(reader.pos);
        let name = reader.read_name();
        if name.is_empty() {
            continue;
        }

        let mut element = XmlElement {
            tag: name,
            line,
            attrs: Vec::new(),
            children: Vec::new(),
        };
        let self_closing = read_attrs(&mut reader, &mut element);
        if self_closing {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(element);
            } else {
                roots.push(element);
            }
        } else {
            stack.push(element);
        }
    }

    while let Some(finished) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(finished);
        } else {
            roots.push(finished);
        }
    }

    roots.into_iter().next().ok_or_else(|| XmlError {
        message: format!("{source}: no elements found"),
    })
}

fn read_attrs(reader: &mut Reader<'_>, element: &mut XmlElement) -> bool {
    while !reader.is_eof() {
        reader.skip_ws();
        if reader.is_eof() {
            return true;
        }
        let b = reader.bytes[reader.pos];
        if b == b'>' {
            reader.pos += 1;
            return false;
        }
        if b == b'/' {
            reader.pos += 1;
            if !reader.is_eof() && reader.bytes[reader.pos] == b'>' {
                reader.pos += 1;
            }
            return true;
        }
        if b == b'<' {
            if reader.try_skip_comment() {
                continue;
            }
            return true;
        }
        if b == b'=' {
            reader.pos += 1;
            continue;
        }
        let name = reader.read_name();
        if name.is_empty() {
            reader.advance_char();
            continue;
        }
        reader.skip_ws();
        if reader.is_eof() || reader.bytes[reader.pos] != b'=' {
            element.attrs.push((name, String::new()));
            continue;
        }
        reader.pos += 1;
        reader.skip_ws();
        let val = reader.read_value();
        element.attrs.push((name, val));
    }
    true
}
