//! Outbound field construction and validation.

use std::collections::HashSet;

use http::header::{HeaderValue, InvalidHeaderValue};
use snafu::Snafu;

use super::{
    ContentDisposition, DispositionParam, DispositionType, ExtendedValue, Parts, Value, parse,
};

/// A component cannot be serialized as an HTTP response header.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum BuildError {
    /// The disposition type must be a token.
    #[snafu(display("invalid disposition type"))]
    InvalidType,
    /// Invalid name, value or extension marker.
    #[snafu(display("invalid parameter at index {index}"))]
    InvalidParameter { index: usize },
    /// Parameter names must be unique ignoring ASCII case.
    #[snafu(display("repeated parameter at index {index}"))]
    DuplicateParameter { index: usize },
    /// The HTTP implementation rejected the encoded field.
    #[snafu(display("invalid header value: {source}"))]
    Header { source: InvalidHeaderValue },
}

impl ContentDisposition {
    /// Suggests saving a file. Non-ASCII names also carry an ASCII fallback.
    #[must_use]
    pub fn attachment(filename: &str) -> Self {
        Self::with_filename(DispositionType::Attachment, filename)
    }

    /// Suggests default processing with a filename for later use.
    #[must_use]
    pub fn inline(filename: &str) -> Self {
        Self::with_filename(DispositionType::Inline, filename)
    }

    fn with_filename(disposition: DispositionType, filename: &str) -> Self {
        let replace = |ch: char| !matches!(ch, '\t' | ' '..='~');
        let parameters = if filename.contains(replace) {
            let fallback = filename.replace(replace, "_");
            let value = ExtendedValue::utf8(filename, None).expect("an omitted language is valid");
            vec![
                DispositionParam::plain("filename", fallback),
                DispositionParam::extended("filename*", value),
            ]
        } else {
            vec![DispositionParam::plain("filename", filename)]
        };
        Self::try_from_parts(disposition, parameters)
            .expect("generated fallback and UTF-8 extension contain only valid field bytes")
    }

    /// Validates all components and serializes once. New extended values must
    /// carry valid UTF-8, and regular values must be ASCII (including HTAB).
    pub fn try_from_parts(
        disposition: DispositionType,
        parameters: Vec<DispositionParam>,
    ) -> Result<Self, BuildError> {
        if !parse::is_token(disposition.as_str().as_bytes()) {
            return Err(BuildError::InvalidType);
        }
        let disposition = DispositionType::from(disposition.as_str());
        let mut wire = disposition.as_str().to_owned();
        let mut seen = HashSet::new();
        for (index, param) in parameters.iter().enumerate() {
            let name = param.name();
            if !parse::is_token(name.as_bytes()) || name == "*" {
                return Err(BuildError::InvalidParameter { index });
            }
            if !seen.insert(name) {
                return Err(BuildError::DuplicateParameter { index });
            }
            wire.push_str("; ");
            wire.push_str(name);
            wire.push('=');
            match &param.value {
                Value::Extended(value)
                    if name.ends_with('*')
                        && value.charset().eq_ignore_ascii_case("UTF-8")
                        && str::from_utf8(value.as_bytes()).is_ok() =>
                {
                    wire.push_str(&value.to_string());
                }
                Value::Plain(bytes)
                    if !name.ends_with('*')
                        && bytes.is_ascii()
                        && bytes.iter().copied().all(parse::field_byte) =>
                {
                    if name == "name" && parse::is_token(bytes) {
                        wire.push_str(str::from_utf8(bytes).expect("a token is ASCII"));
                    } else {
                        wire.push('"');
                        for &byte in bytes {
                            if matches!(byte, b'"' | b'\\') {
                                wire.push('\\');
                            }
                            wire.push(char::from(byte));
                        }
                        wire.push('"');
                    }
                }
                _ => return Err(BuildError::InvalidParameter { index }),
            }
        }
        let wire =
            HeaderValue::from_maybe_shared(wire).map_err(|source| BuildError::Header { source })?;
        Ok(Self {
            parts: Parts {
                disposition,
                parameters,
            },
            wire,
        })
    }
}
