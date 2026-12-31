//! Byte-oriented parameter scanning shared by typed headers and downloads.

use std::collections::HashSet;

use snafu::Snafu;

use super::{DispositionParam, DispositionType, ExtendedValue, Parts};

/// Failure to parse one field value. Offsets count bytes from the start of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Snafu)]
#[non_exhaustive]
pub enum ParseError {
    /// Invalid HTTP field octet.
    #[snafu(display("invalid field byte at {offset}"))]
    Field { offset: usize },
    /// An expected token, separator or quoted string is missing or invalid.
    #[snafu(display("invalid content disposition syntax at {offset}"))]
    Syntax { offset: usize },
    /// A parameter with the same case-insensitive name already occurred.
    #[snafu(display("duplicate parameter at {offset}"))]
    Duplicate { offset: usize },
    /// Invalid RFC 8187 syntax, including bad percent escapes.
    #[snafu(display("invalid extended value at {offset}"))]
    Extended { offset: usize },
}

impl ParseError {
    /// Returns the offending byte offset, or the input length for unexpected EOF.
    #[must_use]
    pub fn offset(self) -> usize {
        match self {
            Self::Field { offset }
            | Self::Syntax { offset }
            | Self::Duplicate { offset }
            | Self::Extended { offset } => offset,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Strict,
    Download,
}

pub(super) fn is_token(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().copied().all(token_byte)
}

fn token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&byte)
}

pub(super) fn field_byte(byte: u8) -> bool {
    byte == b'\t' || (byte >= b' ' && byte != 0x7f)
}

pub(super) fn parse(input: &[u8], mode: Mode) -> Result<Parts, ParseError> {
    if let Some(offset) = input.iter().position(|&byte| !field_byte(byte)) {
        return Err(ParseError::Field { offset });
    }
    let mut cursor = Cursor { input, pos: 0 };
    cursor.ows();
    let disposition = DispositionType::from(cursor.token()?);
    cursor.ows();
    let mut parameters = Vec::new();
    let mut seen = HashSet::new();
    while cursor.pos < input.len() {
        cursor.require(b';')?;
        cursor.ows();
        if mode == Mode::Download && matches!(cursor.peek(), Some(b';') | None) {
            continue;
        }
        let offset = cursor.pos;
        let name = cursor.token()?;
        if name == "*" {
            return Err(ParseError::Syntax { offset });
        }
        // Count even a discarded parameter. A second occurrence is ambiguous.
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(ParseError::Duplicate { offset });
        }
        cursor.ows();
        cursor.require(b'=')?;
        cursor.ows();
        if name.ends_with('*') {
            let value = cursor.extended();
            match value {
                Ok(value) => parameters.push(DispositionParam::extended(name, value)),
                Err(ParseError::Extended { .. }) if mode == Mode::Download => {}
                Err(error) => return Err(error),
            }
        } else {
            let value = if cursor.peek() == Some(b'"') {
                cursor.quoted()?
            } else {
                cursor.token()?.as_bytes().to_vec()
            };
            parameters.push(DispositionParam::plain(name, value));
        }
        cursor.ows();
    }
    Ok(Parts {
        disposition,
        parameters,
    })
}

struct Cursor<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn require(&mut self, byte: u8) -> Result<(), ParseError> {
        if self.peek() != Some(byte) {
            return Err(ParseError::Syntax { offset: self.pos });
        }
        self.pos += 1;
        Ok(())
    }

    fn ows(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn token(&mut self) -> Result<&'a str, ParseError> {
        let start = self.pos;
        while self.peek().is_some_and(token_byte) {
            self.pos += 1;
        }
        if start == self.pos {
            return Err(ParseError::Syntax { offset: start });
        }
        Ok(str::from_utf8(&self.input[start..self.pos]).expect("token bytes are ASCII"))
    }

    fn quoted(&mut self) -> Result<Vec<u8>, ParseError> {
        self.require(b'"')?;
        let mut value = Vec::new();
        while let Some(byte) = self.peek() {
            self.pos += 1;
            match byte {
                b'"' => return Ok(value),
                b'\\' => {
                    value.push(self.peek().ok_or(ParseError::Syntax { offset: self.pos })?);
                    self.pos += 1;
                }
                _ => value.push(byte),
            }
        }
        Err(ParseError::Syntax { offset: self.pos })
    }

    fn extended(&mut self) -> Result<ExtendedValue, ParseError> {
        let offset = self.pos;
        // Quoted ext-values are invalid. Consume a complete quoted string
        // before discarding one so embedded delimiters never create parameters.
        if self.peek() == Some(b'"') {
            self.quoted()?;
            return Err(ParseError::Extended { offset });
        }
        // An unescaped space invalidates this value. An assignment after
        // whitespace may instead be another parameter missing its delimiter.
        let mut whitespace = false;
        while let Some(byte) = self.peek() {
            match byte {
                b';' => break,
                b' ' | b'\t' => whitespace = true,
                b'=' if whitespace => return Err(ParseError::Syntax { offset: self.pos }),
                b',' | b'"' | b'\\' => return Err(ParseError::Syntax { offset: self.pos }),
                _ => {}
            }
            self.pos += 1;
        }
        ExtendedValue::parse(self.input[offset..self.pos].trim_ascii_end(), offset)
    }
}
