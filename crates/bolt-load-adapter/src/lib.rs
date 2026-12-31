//! HTTP adapters with a shared policy for untrusted download names.

#[cfg(any(feature = "reqwest", feature = "ureq2"))]
mod filename;
use bolt_load_core::adapter::*;
#[cfg(any(feature = "reqwest", feature = "ureq2"))]
pub use bolt_load_http::header::DecodeError;

#[cfg(feature = "reqwest")]
pub mod reqwest;

#[cfg(feature = "ureq2")]
#[expect(
    clippy::result_large_err,
    reason = "the module re-exports ureq's large error type"
)]
pub mod ureq2;
