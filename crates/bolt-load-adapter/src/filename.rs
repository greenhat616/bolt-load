//! Apply one filename policy to both clients' metadata responses.

use std::sync::Arc;

use bolt_load_http::header;

use super::DecodeError;

type Extra = dyn Fn(&str, &[u8]) -> Result<String, DecodeError> + Send + Sync;

#[derive(Default, Clone)]
pub(super) struct FilenameDecoder(Option<Arc<Extra>>);

impl FilenameDecoder {
    pub(super) fn new(
        f: impl Fn(&str, &[u8]) -> Result<String, DecodeError> + Send + Sync + 'static,
    ) -> Self {
        Self(Some(Arc::new(f)))
    }

    pub(super) fn suggest(&self, field: &[u8]) -> Option<String> {
        header::download_filename_with(field, |label, bytes| {
            self.0.as_ref().ok_or(DecodeError::UnsupportedCharset)?(label, bytes)
        })
    }
}
