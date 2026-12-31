//! RFC 8187 extended parameters and explicit character decoding.

use std::{fmt, str::FromStr};

use language_tags::LanguageTag;
use snafu::Snafu;

use super::ParseError;

/// A failure to interpret otherwise well-formed parameter bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Snafu)]
#[non_exhaustive]
pub enum DecodeError {
    /// No decoder recognized the declared label.
    #[snafu(display("unsupported character set"))]
    UnsupportedCharset,
    /// The octets are invalid in the declared character set.
    #[snafu(display("invalid byte sequence"))]
    InvalidBytes,
    /// A plain filename contains non-ASCII octets without a charset.
    #[snafu(display("no character set declared"))]
    UndeclaredCharset,
}

/// An extended parameter with its original label and percent-decoded octets.
///
/// Parsing preserves even unfamiliar labels. Use [Self::decode_with] to
/// supply an additional decoder without changing the HTTP dependency tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtendedValue {
    charset: String,
    language: Option<String>,
    bytes: Vec<u8>,
}

impl ExtendedValue {
    /// Creates a UTF-8 parameter, validating the optional BCP 47 language tag.
    pub fn utf8(value: &str, language: Option<&str>) -> Result<Self, ParseError> {
        if let Some(tag) = language {
            validate_language(tag, 0)?;
        }
        Ok(Self {
            charset: "UTF-8".to_owned(),
            language: language.map(str::to_owned),
            bytes: value.as_bytes().to_vec(),
        })
    }

    /// The charset label exactly as supplied by the sender.
    #[must_use]
    pub fn charset(&self) -> &str {
        &self.charset
    }

    /// The language tag, if present.
    #[must_use]
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// The octets after a single percent-decoding pass.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Decodes UTF-8 or ISO-8859-1, rejecting malformed UTF-8.
    pub fn decode(&self) -> Result<String, DecodeError> {
        self.decode_with(|_, _| Err(DecodeError::UnsupportedCharset))
    }

    /// Calls `extra` only for other labels, passing the original label and octets.
    /// Direct decoding checks the label even for an empty value. Filename
    /// selection skips empty candidates before calling this method.
    pub fn decode_with<F>(&self, extra: F) -> Result<String, DecodeError>
    where
        F: FnOnce(&str, &[u8]) -> Result<String, DecodeError>,
    {
        if self.charset.eq_ignore_ascii_case("UTF-8") {
            str::from_utf8(&self.bytes)
                .map(str::to_owned)
                .map_err(|_| DecodeError::InvalidBytes)
        } else if self.charset.eq_ignore_ascii_case("ISO-8859-1") {
            // Web encoding libraries commonly alias this label to Windows-1252.
            Ok(self.bytes.iter().copied().map(char::from).collect())
        } else {
            extra(&self.charset, &self.bytes)
        }
    }

    pub(super) fn parse(input: &[u8], offset: usize) -> Result<Self, ParseError> {
        let invalid = |at| ParseError::Extended {
            offset: offset + at,
        };
        let mut fields = input.splitn(3, |&b| b == b'\'');
        let label = fields.next().unwrap_or_default();
        if label.is_empty() {
            return Err(invalid(0));
        }
        if let Some(at) = label.iter().position(|&b| !mime_charset_char(b)) {
            return Err(invalid(at));
        }
        let charset = str::from_utf8(label).map_err(|_| invalid(0))?;
        let lang = fields.next().ok_or_else(|| invalid(label.len()))?;
        let value = fields.next().ok_or_else(|| invalid(input.len()))?;
        let language = if lang.is_empty() {
            None
        } else {
            let at = label.len() + 1;
            let tag = str::from_utf8(lang).map_err(|_| invalid(at))?;
            validate_language(tag, offset + at)?;
            Some(tag.to_owned())
        };
        let mut bytes = Vec::with_capacity(value.len());
        let mut rest = value;
        while let Some((&byte, tail)) = rest.split_first() {
            if attr_char(byte) {
                bytes.push(byte);
                rest = tail;
            } else if let [b'%', hi, lo, more @ ..] = rest {
                let at = input.len() - rest.len();
                let hex = |b: u8| char::from(b).to_digit(16).ok_or_else(|| invalid(at));
                bytes.push((hex(*hi)? * 16 + hex(*lo)?) as u8);
                rest = more;
            } else {
                return Err(invalid(input.len() - rest.len()));
            }
        }
        Ok(Self {
            charset: charset.to_owned(),
            language,
            bytes,
        })
    }
}

impl FromStr for ExtendedValue {
    type Err = ParseError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Self::parse(input.as_bytes(), 0)
    }
}

fn validate_language(tag: &str, offset: usize) -> Result<(), ParseError> {
    // language-tags 0.3 accepts malformed standalone private-use tags.
    // Enforce RFC 5646 §2.1 subtag boundaries before checking the grammar.
    if !tag.split('-').all(|part| {
        (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) {
        return Err(ParseError::Extended { offset });
    }
    tag.parse::<LanguageTag>()
        .map(|_| ())
        .map_err(|_| ParseError::Extended { offset })
}

fn mime_charset_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&+-^_\x60{}~".contains(&b)
}

fn attr_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$&+-.^_\x60|~".contains(&b)
}

impl fmt::Display for ExtendedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}'{}'",
            self.charset,
            self.language().unwrap_or_default()
        )?;
        for &byte in &self.bytes {
            if attr_char(byte) {
                write!(f, "{}", char::from(byte))?;
            } else {
                write!(f, "%{byte:02X}")?;
            }
        }
        Ok(())
    }
}
