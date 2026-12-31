//! HTTP Content-Disposition (RFC 6266), including RFC 8187 filename parameters.
//!
//! Typed header conversion rejects malformed fields. Download adapters may
//! recover from empty parameter slots and malformed extended values using
//! [download_filename_with]. Neither entry point guesses a character set.
//!
//! ```
//! use bolt_load_http::header::ContentDisposition;
//! use headers::HeaderMapExt;
//! use http::{HeaderMap, HeaderValue, header::CONTENT_DISPOSITION};
//!
//! let mut map = HeaderMap::new();
//! map.typed_insert(ContentDisposition::attachment("报告.pdf"));
//! let value: &HeaderValue = &map[CONTENT_DISPOSITION];
//! let cd = ContentDisposition::try_from(value)?;
//! assert_eq!(cd.filename_bytes(), Some(&b"__.pdf"[..]));
//! assert_eq!(cd.preferred_filename()?.as_deref(), Some("报告.pdf"));
//! assert_eq!(map.typed_try_get::<ContentDisposition>()?, Some(cd));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod parse;
mod write;

use std::{fmt, str::FromStr};

use headers::Header;
use http::header::{CONTENT_DISPOSITION, HeaderName, HeaderValue};

pub use self::{parse::ParseError, write::BuildError};
use super::{DecodeError, ExtendedValue};

/// How the sender suggests handling the body.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DispositionType {
    /// Default processing.
    Inline,
    /// Save locally.
    Attachment,
    /// A multipart form field.
    FormData,
    /// Unrecognized disposition, generally treated as an attachment.
    Ext(String),
}

impl From<&str> for DispositionType {
    fn from(value: &str) -> Self {
        if value.eq_ignore_ascii_case("inline") {
            Self::Inline
        } else if value.eq_ignore_ascii_case("attachment") {
            Self::Attachment
        } else if value.eq_ignore_ascii_case("form-data") {
            Self::FormData
        } else {
            Self::Ext(value.to_owned())
        }
    }
}

impl DispositionType {
    /// The disposition token, canonicalized for known types.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Inline => "inline",
            Self::Attachment => "attachment",
            Self::FormData => "form-data",
            Self::Ext(value) => value,
        }
    }
}

impl fmt::Display for DispositionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A parameter in field order. [ContentDisposition::try_from_parts] validates
/// names, values and uniqueness before constructing an outbound header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispositionParam {
    name: String,
    value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Plain(Vec<u8>),
    Extended(ExtendedValue),
}

impl DispositionParam {
    /// A regular parameter with unquoted octets.
    #[must_use]
    pub fn plain(name: &str, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.to_ascii_lowercase(),
            value: Value::Plain(bytes.into()),
        }
    }

    /// An extended parameter. Include the final star in the name.
    #[must_use]
    pub fn extended(name: &str, value: ExtendedValue) -> Self {
        Self {
            name: name.to_ascii_lowercase(),
            value: Value::Extended(value),
        }
    }

    /// Lowercase name including the star for extended parameters.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Unquoted bytes of a regular parameter, with quoted pairs resolved.
    #[must_use]
    pub fn plain_bytes(&self) -> Option<&[u8]> {
        match &self.value {
            Value::Plain(value) => Some(value),
            Value::Extended(_) => None,
        }
    }

    /// The extended value with charset and language information.
    #[must_use]
    pub fn extended_value(&self) -> Option<&ExtendedValue> {
        match &self.value {
            Value::Extended(value) => Some(value),
            Value::Plain(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parts {
    disposition: DispositionType,
    parameters: Vec<DispositionParam>,
}

impl Parts {
    fn parameter(&self, name: &str) -> Option<&DispositionParam> {
        self.parameters
            .iter()
            .find(|param| param.name.eq_ignore_ascii_case(name))
    }

    fn filename_bytes(&self) -> Option<&[u8]> {
        self.parameter("filename")?.plain_bytes()
    }

    fn filename_ext(&self) -> Option<&ExtendedValue> {
        self.parameter("filename*")?.extended_value()
    }

    fn select<F>(&self, extra: F) -> Result<Option<String>, DecodeError>
    where
        F: FnOnce(&str, &[u8]) -> Result<String, DecodeError>,
    {
        let mut failure = None;
        if let Some(ext) = self.filename_ext().filter(|ext| !ext.as_bytes().is_empty()) {
            match ext.decode_with(extra) {
                Ok(name) if !name.is_empty() => return Ok(Some(name)),
                Ok(_) => {}
                Err(error) => failure = Some(error),
            }
        }
        if let Some(bytes) = self.filename_bytes().filter(|bytes| !bytes.is_empty()) {
            if bytes.is_ascii() {
                return Ok(Some(
                    str::from_utf8(bytes).expect("ASCII is UTF-8").to_owned(),
                ));
            }
            return Err(failure.unwrap_or(DecodeError::UndeclaredCharset));
        }
        failure.map_or(Ok(None), Err)
    }
}

/// A validated field. Parsed values retain the original wire bytes, including
/// opaque octets. Use [Self::as_ref] for byte-exact forwarding.
#[derive(Debug, Clone)]
pub struct ContentDisposition {
    parts: Parts,
    wire: HeaderValue,
}

impl PartialEq for ContentDisposition {
    fn eq(&self, other: &Self) -> bool {
        self.parts == other.parts
    }
}

impl Eq for ContentDisposition {}

impl ContentDisposition {
    /// Parses one field, rejecting invalid syntax and duplicate names.
    pub fn parse_bytes(input: &[u8]) -> Result<Self, ParseError> {
        let parts = parse::parse(input, parse::Mode::Strict)?;
        let wire = HeaderValue::from_bytes(input).map_err(|_| ParseError::Field { offset: 0 })?;
        Ok(Self { parts, wire })
    }

    /// Returns the disposition, including unknown extension types.
    #[must_use]
    pub fn disposition(&self) -> &DispositionType {
        &self.parts.disposition
    }

    /// Returns the parameters in field order.
    #[must_use]
    pub fn parameters(&self) -> &[DispositionParam] {
        &self.parts.parameters
    }

    /// Looks up a case-insensitive parameter name, including any trailing star.
    #[must_use]
    pub fn parameter(&self, name: &str) -> Option<&DispositionParam> {
        self.parts.parameter(name)
    }

    /// Consumes the field and returns the components without cached bytes.
    #[must_use]
    pub fn into_parts(self) -> (DispositionType, Vec<DispositionParam>) {
        (self.parts.disposition, self.parts.parameters)
    }

    /// Plain filename bytes without quotes. No charset is declared.
    #[must_use]
    pub fn filename_bytes(&self) -> Option<&[u8]> {
        self.parts.filename_bytes()
    }

    /// Returns the extended filename even if its charset is unsupported.
    #[must_use]
    pub fn filename_ext(&self) -> Option<&ExtendedValue> {
        self.parts.filename_ext()
    }

    /// Prefers a nonempty extended filename, falling back to a plain ASCII name.
    /// Empty or missing names yield `Ok(None)`. A decoding failure is returned
    /// when no usable fallback exists. The result is an untrusted suggestion.
    pub fn preferred_filename(&self) -> Result<Option<String>, DecodeError> {
        self.preferred_filename_with(|_, _| Err(DecodeError::UnsupportedCharset))
    }

    /// Like [Self::preferred_filename], with one optional call to an extra
    /// decoder for a nonempty extended name outside UTF-8 and ISO-8859-1.
    pub fn preferred_filename_with<F>(&self, extra: F) -> Result<Option<String>, DecodeError>
    where
        F: FnOnce(&str, &[u8]) -> Result<String, DecodeError>,
    {
        self.parts.select(extra)
    }
}

/// Selects an untrusted name from a single response field. Ignores empty
/// parameter slots and delimited malformed extended values (RFC 6266 §3).
/// The caller must reject multiple field lines before calling this function.
#[must_use]
pub fn download_filename_with<F>(input: &[u8], extra: F) -> Option<String>
where
    F: FnOnce(&str, &[u8]) -> Result<String, DecodeError>,
{
    parse::parse(input, parse::Mode::Download)
        .ok()?
        .select(extra)
        .ok()
        .flatten()
}

impl FromStr for ContentDisposition {
    type Err = ParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse_bytes(value.as_bytes())
    }
}

impl TryFrom<HeaderValue> for ContentDisposition {
    type Error = ParseError;

    fn try_from(wire: HeaderValue) -> Result<Self, Self::Error> {
        let parts = parse::parse(wire.as_bytes(), parse::Mode::Strict)?;
        Ok(Self { parts, wire })
    }
}

impl TryFrom<&HeaderValue> for ContentDisposition {
    type Error = ParseError;

    fn try_from(wire: &HeaderValue) -> Result<Self, Self::Error> {
        let parts = parse::parse(wire.as_bytes(), parse::Mode::Strict)?;
        Ok(Self {
            parts,
            wire: wire.clone(),
        })
    }
}

impl AsRef<HeaderValue> for ContentDisposition {
    fn as_ref(&self) -> &HeaderValue {
        &self.wire
    }
}

impl From<ContentDisposition> for HeaderValue {
    fn from(cd: ContentDisposition) -> Self {
        cd.wire
    }
}

impl From<&ContentDisposition> for HeaderValue {
    fn from(cd: &ContentDisposition) -> Self {
        cd.wire.clone()
    }
}

impl fmt::Display for ContentDisposition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(self.wire.as_bytes()))
    }
}

impl Header for ContentDisposition {
    fn name() -> &'static HeaderName {
        &CONTENT_DISPOSITION
    }

    fn decode<'i, I>(values: &mut I) -> Result<Self, headers::Error>
    where
        I: Iterator<Item = &'i HeaderValue>,
    {
        let first = values.next().ok_or_else(headers::Error::invalid)?;
        if values.next().is_some() {
            return Err(headers::Error::invalid());
        }
        Self::try_from(first).map_err(|_| headers::Error::invalid())
    }

    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        values.extend(std::iter::once(self.wire.clone()));
    }
}
