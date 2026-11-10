use std::{
    error::Error as _,
    io::ErrorKind,
    ops::Range,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime},
};

use async_once_cell::OnceCell;
use bolt_load_http::{
    ContentCoding, RangeHeaders, Validator, classify_status, header::parse_retry_after,
    if_range_validator, is_strong_etag, limit_range_body, validate_range_response,
};
use futures::Stream;
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_LENGTH,
    CONTENT_RANGE, CONTENT_TYPE, DATE, ETAG, HeaderName, IF_RANGE, LAST_MODIFIED, RANGE,
    RETRY_AFTER,
};
use snafu::IntoError;
use url::Url;

use super::{
    AnyBytesStream, AnyStream, BoltLoadAdapter, BoltLoadAdapterMeta, ContentRange, DecodeError,
    FullResponse,
    error::{
        AdapterError, UnretryableError, retryable::IoSnafu as RetryableIoSnafu,
        unretryable::IoSnafu as UnretryableIoSnafu,
    },
    filename::FilenameDecoder,
};

type BeforeRequestFn =
    Arc<dyn Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder + Send + Sync>;

struct Context {
    pub is_range_stream_available: bool,
    /// Its `validator` is what every range request sends in `If-Range`.
    pub meta: BoltLoadAdapterMeta,
}

/// `meta` with the validators of `response`, a response to a GET: its
/// strong `ETag`, its `Last-Modified`, and the validator for `If-Range`,
/// which the range requests send from the meta. A repeated field counts as
/// missing.
///
/// Only a GET shows the validators that a range request is checked
/// against; some servers send others with a HEAD.
fn with_validators(meta: BoltLoadAdapterMeta, response: &reqwest::Response) -> BoltLoadAdapterMeta {
    let etag = single(response, &ETAG);
    let last_modified = single(response, &LAST_MODIFIED);
    let validator = if_range_validator(etag, last_modified, single(response, &DATE));
    meta.with_etag(
        etag.filter(|etag| is_strong_etag(etag))
            .map(|etag| etag.trim().to_owned()),
    )
    .with_last_modified(last_modified.map(|value| value.trim().to_owned()))
    .with_validator(validator)
}

#[derive(Clone)]
struct Target(reqwest::Method, Url);

#[derive(Debug, Clone, Copy)]
enum ContentSize {
    ContentRange(u64),
    ContentLength(u64),
    Unknown,
}

impl ContentSize {
    fn to_u64(self) -> Option<u64> {
        match self {
            ContentSize::ContentRange(size) => Some(size),
            ContentSize::ContentLength(size) => Some(size),
            ContentSize::Unknown => None,
        }
    }
}

#[derive(Clone)]
#[non_exhaustive]
pub struct ReqwestAdapter {
    client: reqwest::Client,
    target: Target,
    context: Arc<OnceCell<Context>>,
    filename_decoder: FilenameDecoder,
    before_request: Option<BeforeRequestFn>,
}

pub trait IntoReqwestAdapter {
    fn into_reqwest_adapter(self, target: (reqwest::Method, Url)) -> ReqwestAdapter;
}

impl IntoReqwestAdapter for reqwest::Client {
    fn into_reqwest_adapter(self, target: (reqwest::Method, Url)) -> ReqwestAdapter {
        ReqwestAdapter {
            client: self,
            target: Target(target.0, target.1),
            context: Arc::new(OnceCell::new()),
            filename_decoder: FilenameDecoder::default(),
            before_request: None,
        }
    }
}

#[derive(Debug, snafu::Snafu)]
#[snafu(transparent)]
pub struct ReqwestError {
    source: reqwest::Error,
}

impl From<ReqwestError> for AdapterError {
    fn from(ReqwestError { source: e }: ReqwestError) -> Self {
        // Responses go through `check_status`; this only catches a status
        // error whose headers are already gone.
        if let Some(status) = e.status() {
            return classify_status(status.as_u16(), None);
        }
        if is_undecodable(&e) {
            return UnretryableError::BodyUndecodable {
                source: Arc::new(std::io::Error::new(ErrorKind::InvalidData, e.to_string())),
            }
            .into();
        }
        if e.is_builder() || e.is_body() {
            return UnretryableIoSnafu {}
                .into_error(Arc::new(std::io::Error::other(e.to_string())))
                .into();
        }

        // fallback to other errors
        RetryableIoSnafu {}
            .into_error(Arc::new(std::io::Error::other(e.to_string())))
            .into()
    }
}

fn header<'a>(response: &'a reqwest::Response, name: &HeaderName) -> Option<&'a str> {
    response.headers().get(name).and_then(|v| v.to_str().ok())
}

/// The value of a field that occurs once, such as `ETag`: `None` when it is
/// missing, repeated, or not UTF-8.
fn single<'a>(response: &'a reqwest::Response, name: &HeaderName) -> Option<&'a str> {
    let mut values = response.headers().get_all(name).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    std::str::from_utf8(value.as_bytes()).ok()
}

/// Every line of a field, combined as [`RangeHeaders`] expects.
fn combined(response: &reqwest::Response, name: &HeaderName) -> Option<String> {
    let values: Vec<_> = response
        .headers()
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// The combined `Content-Encoding`, unless it is `identity`.
fn content_coding(response: &reqwest::Response) -> Option<String> {
    combined(response, &CONTENT_ENCODING)
        .filter(|value| !ContentCoding::parse_list(value).is_empty())
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    header(response, &RETRY_AFTER).and_then(|v| parse_retry_after(v, SystemTime::now()))
}

/// Classify an error status. Unlike `error_for_status`, this still sees the
/// headers, so `Retry-After` reaches [`classify_status`].
fn check_status(response: reqwest::Response) -> Result<reqwest::Response, AdapterError> {
    let status = response.status();
    if !(status.is_client_error() || status.is_server_error()) {
        return Ok(response);
    }
    Err(classify_status(status.as_u16(), retry_after(&response)))
}

/// Check that a range response carries `requested`, and return its range;
/// `if_range` is what the request sent in `If-Range`.
fn check_range(
    response: &reqwest::Response,
    requested: Range<u64>,
    expected_total: Option<u64>,
    if_range: Option<&Validator>,
) -> Result<ContentRange, AdapterError> {
    let content_range = combined(response, &CONTENT_RANGE);
    let content_type = combined(response, &CONTENT_TYPE);
    let content_encoding = combined(response, &CONTENT_ENCODING);
    let headers = RangeHeaders::default()
        .with_content_range(content_range.as_deref())
        .with_content_type(content_type.as_deref())
        .with_content_encoding(content_encoding.as_deref())
        .with_retry_after(retry_after(response))
        .with_if_range(if_range)
        .with_etag(single(response, &ETAG))
        .with_last_modified(single(response, &LAST_MODIFIED));
    validate_range_response(
        response.status().as_u16(),
        &headers,
        requested,
        expected_total,
    )
}

impl ReqwestAdapter {
    /// Adds a decoder for nonempty extended filenames outside UTF-8 and ISO-8859-1.
    /// It receives the declared charset and the percent-decoded octets. An
    /// error permits fallback to a plain ASCII filename. Returned names are
    /// untrusted and are checked by the task when saving into a directory.
    #[must_use]
    pub fn with_filename_decoder<F>(mut self, extra: F) -> Self
    where
        F: Fn(&str, &[u8]) -> Result<String, DecodeError> + Send + Sync + 'static,
    {
        self.filename_decoder = FilenameDecoder::new(extra);
        // Clones with different decoders cannot share the resolved filename.
        self.context = Arc::new(OnceCell::new());
        self
    }

    async fn perform_head(&self) -> Result<reqwest::Response, AdapterError> {
        let response = self
            .apply_before_request(
                self.client
                    .head(self.target.1.clone())
                    .header(ACCEPT_ENCODING, "identity"),
            )
            .send()
            .await
            .map_err(ReqwestError::from)?;
        check_status(response)
    }

    /// Customize every request before it is sent: the probe, the HEAD,
    /// full and range requests.
    ///
    /// The adapter sets `If-Range` on range requests from
    /// [`BoltLoadAdapterMeta::validator`], and checks every range response
    /// against that cached value whatever was sent. So `f` must not replace
    /// the `If-Range` it set, nor add one when the meta has no validator;
    /// default headers of the `reqwest::Client` must not carry one either.
    /// Otherwise a range of another version can pass as this one, or a
    /// range of this one fail as a changed resource.
    pub fn before_request(
        &mut self,
        f: impl Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder + Send + Sync + 'static,
    ) {
        self.before_request = Some(Arc::new(f));
    }

    #[inline]
    fn apply_before_request(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.before_request.as_ref() {
            Some(f) => f(builder),
            _ => builder,
        }
    }

    fn get_content_size(response: &reqwest::Response) -> ContentSize {
        // First, try to parse the `Content-Range` header
        let content_size: Option<u64> = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split_once('/'))
            .and_then(|(_, end)| end.parse().ok());
        // Then, try to parse the `Content-Length` header
        match content_size {
            Some(size) if size > 0 => ContentSize::ContentRange(size),
            _ => {
                let content_length: Option<u64> = response
                    .content_length()
                    .filter(|&len| len > 0)
                    // fallback to just parse the CONTENT_LENGTH header
                    .or_else(|| {
                        response
                            .headers()
                            .get(CONTENT_LENGTH)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse().ok())
                    });
                match content_length {
                    Some(size) => ContentSize::ContentLength(size),
                    None => ContentSize::Unknown,
                }
            }
        }
    }

    fn suggest_filename(&self, response: &reqwest::Response) -> Option<String> {
        let mut values = response.headers().get_all(CONTENT_DISPOSITION).iter();
        let only = values.next()?;
        if values.next().is_some() {
            return None;
        }
        self.filename_decoder.suggest(only.as_bytes())
    }

    async fn get_context(&self) -> Result<&Context, AdapterError> {
        self.context
            .get_or_try_init(fetch_remote_meta(self))
            .await
            .inspect_err(|e| {
                bolt_load_utils::telemetry::error!("failed to get context: {}", e);
            })
    }
}

/// Whether the body bytes themselves could not be decoded, as opposed to a
/// connection that broke while they were decoded.
///
/// A client built with a decoder reports every body error as a decode error,
/// plain bodies included. The source chain tells the two apart: a broken
/// connection carries a `hyper::Error`, a decoder failure only the decoder's
/// `io::Error` (`InvalidData` for a bad header, `UnexpectedEof` for a stream
/// that stops early). Retrying cannot fix the latter.
fn is_undecodable(e: &reqwest::Error) -> bool {
    if !e.is_decode() || e.is_timeout() {
        return false;
    }
    let mut undecodable = false;
    let mut source = e.source();
    while let Some(error) = source {
        if error.is::<hyper::Error>() {
            return false;
        }
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            undecodable |= matches!(io.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof);
        }
        source = error.source();
    }
    undecodable
}

struct ReqwestStream<'a>(AnyStream<'a, Result<bytes::Bytes, reqwest::Error>>);

impl<'a> Stream for ReqwestStream<'a> {
    type Item = Result<bytes::Bytes, AdapterError>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        Pin::new(&mut self.get_mut().0)
            .poll_next(cx)
            .map(|opt| opt.map(|res| res.map_err(ReqwestError::from).map_err(AdapterError::from)))
    }
}

async fn fetch_remote_meta(adapter: &ReqwestAdapter) -> Result<Context, AdapterError> {
    // Firstly, try to perform a `RANGE` GET request to test if the remote source supports range requests
    let Target(method, url) = adapter.target.clone();
    let response = adapter
        .apply_before_request(
            adapter
                .client
                .request(method.clone(), url.clone())
                .header(RANGE, "bytes=0-0")
                .header(ACCEPT_ENCODING, "identity"),
        )
        .send()
        .await
        .map_err(ReqwestError::from)?;

    // Only a 206 that proves its offsets shows range support; a coded one
    // does not.
    let probed = check_range(&response, 0..1, None, None).ok();
    let probe_coding = content_coding(&response);
    let mut is_range_stream_available = probed.is_some();
    if let Some(size) = probed.and_then(|range| range.complete) {
        let meta =
            BoltLoadAdapterMeta::new(size).with_filename(adapter.suggest_filename(&response));
        let meta = with_validators(meta, &response);
        return Ok(Context {
            is_range_stream_available,
            meta,
        });
    }
    // The validators come from the GET, if it succeeded, never from the
    // HEAD: a range request is checked against those of a GET. A failed or
    // rejected GET leaves none, so for the adapter's life its ranges carry
    // no `If-Range`, and a change goes unnoticed.
    let probe = response.status().is_success().then_some(response);

    // Try to perform a `HEAD` request to get the meta
    let response = adapter.perform_head().await?;
    // A weak signal: every range response is still checked.
    if !is_range_stream_available
        && header(&response, &ACCEPT_RANGES).is_some_and(|v| v.trim().eq_ignore_ascii_case("bytes"))
    {
        is_range_stream_available = true;
    }

    let meta = BoltLoadAdapterMeta::new(
        ReqwestAdapter::get_content_size(&response)
            .to_u64()
            .unwrap_or_default(),
    )
    .with_filename(adapter.suggest_filename(&response))
    .with_content_encoding(content_coding(&response).or(probe_coding));
    let meta = match &probe {
        Some(probe) => with_validators(meta, probe),
        None => meta,
    };
    Ok(Context {
        is_range_stream_available,
        meta,
    })
}

impl BoltLoadAdapter for ReqwestAdapter {
    async fn retrieve_meta(&self) -> Result<BoltLoadAdapterMeta, AdapterError> {
        let context = self.get_context().await?;

        Ok(context.meta.clone())
    }

    async fn is_range_stream_available(&self) -> bool {
        match self.get_context().await {
            Ok(context) => context.is_range_stream_available,
            Err(_) => false,
        }
    }

    async fn full_stream(&self) -> Result<FullResponse, AdapterError> {
        let response = self
            .apply_before_request(
                self.client
                    .request(self.target.0.clone(), self.target.1.clone())
                    .header(ACCEPT_ENCODING, "identity"),
            )
            .send()
            .await
            .map_err(ReqwestError::from)?;
        let response = check_status(response)?;
        // A decoding client has dropped the header of what it decodes.
        let content_encoding = combined(&response, &CONTENT_ENCODING);
        let content_type = combined(&response, &CONTENT_TYPE);
        let stream = ReqwestStream(Box::pin(response.bytes_stream()));
        Ok(FullResponse::new(Box::pin(stream))
            .with_content_encoding(content_encoding)
            .with_content_type(content_type))
    }

    /// A range, made conditional on the validator retrieved with the
    /// metadata, and checked against it and the size, once retrieved.
    async fn range_stream(&self, start: u64, end: u64) -> Result<AnyBytesStream, AdapterError> {
        let context = self.context.get();
        let if_range = context.and_then(|context| context.meta.validator.as_ref());
        let mut request = self
            .client
            .request(self.target.0.clone(), self.target.1.clone())
            .header(RANGE, format!("bytes={}-{}", start, end - 1))
            .header(ACCEPT_ENCODING, "identity");
        if let Some(validator) = if_range {
            request = request.header(IF_RANGE, validator.as_str());
        }
        let response = self
            .apply_before_request(request)
            .send()
            .await
            .map_err(ReqwestError::from)?;
        let expected_total = context
            .map(|context| context.meta.content_size)
            .filter(|&size| size > 0);
        let got = check_range(&response, start..end, expected_total, if_range)?;
        let stream = ReqwestStream(Box::pin(response.bytes_stream()));
        Ok(limit_range_body(Box::pin(stream), got))
    }
}

#[cfg(test)]
mod test {
    use bolt_load_tests::adapter::http_server;
    use futures::StreamExt;
    use pretty_assertions::assert_eq;

    use super::*;

    fn local_client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    /// The metadata of a response with `headers`.
    fn validators_of(headers: &[(&str, &str)]) -> BoltLoadAdapterMeta {
        let mut response = http::Response::builder().status(200);
        for (name, value) in headers {
            response = response.header(*name, *value);
        }
        let response = reqwest::Response::from(response.body(Vec::<u8>::new()).unwrap());
        with_validators(BoltLoadAdapterMeta::new(1), &response)
    }

    const OLD: &str = "Sun, 08 Nov 2026 12:00:09 GMT";
    const DATE: &str = "Sun, 08 Nov 2026 12:00:10 GMT";

    /// The validators of a response, `None` for a field that is missing or
    /// repeated: a `Last-Modified` without `Date`, or with a repeated one,
    /// is no validator.
    #[test]
    fn validators_come_from_single_fields() {
        let date = |value: &str| Some(Validator::LastModified(value.into()));
        let meta = validators_of(&[("last-modified", OLD)]);
        assert_eq!(meta.last_modified.as_deref(), Some(OLD));
        assert_eq!(meta.validator, None);
        assert_eq!(
            validators_of(&[("last-modified", OLD), ("date", DATE)]).validator,
            date(OLD)
        );
        assert_eq!(
            validators_of(&[("last-modified", OLD), ("date", DATE), ("date", DATE)]).validator,
            None
        );
        let meta = validators_of(&[
            ("last-modified", OLD),
            ("last-modified", OLD),
            ("date", DATE),
        ]);
        assert_eq!((meta.last_modified, meta.validator), (None, None));
        let meta = validators_of(&[
            ("etag", "\"a\""),
            ("etag", "\"a\""),
            ("last-modified", OLD),
            ("date", DATE),
        ]);
        assert_eq!((meta.etag, meta.validator), (None, date(OLD)));
        let meta = validators_of(&[
            ("etag", "\"a\", \"b\""),
            ("last-modified", OLD),
            ("date", DATE),
        ]);
        assert_eq!((meta.etag, meta.validator), (None, date(OLD)));
        let meta = validators_of(&[("etag", "W/\"a\""), ("last-modified", OLD), ("date", DATE)]);
        assert_eq!((meta.etag, meta.validator), (None, None));
        let meta = validators_of(&[("etag", "\"a\""), ("last-modified", OLD)]);
        assert_eq!(meta.etag.as_deref(), Some("\"a\""));
        assert_eq!(meta.validator, Some(Validator::StrongEtag("\"a\"".into())));
    }

    #[tokio::test]
    async fn test_get_content_size() {
        let content_size: u64 = 1024 * 1024;
        let (port, _) = http_server::create_http_server_with_file_size(content_size as usize)
            .await
            .unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/no_range")).unwrap();
        let client = local_client();
        let adapter = client
            .clone()
            .into_reqwest_adapter((reqwest::Method::GET, url));
        assert_eq!(
            adapter.retrieve_meta().await.unwrap().content_size,
            content_size
        );

        let url = Url::parse(&format!("http://localhost:{port}/range")).unwrap();
        let adapter = client.into_reqwest_adapter((reqwest::Method::GET, url));
        assert_eq!(
            adapter.retrieve_meta().await.unwrap().content_size,
            content_size
        );
    }

    #[tokio::test]
    async fn test_suggest_filename() {
        let (port, _) = http_server::create_http_server().await.unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/no_range")).unwrap();
        let client = local_client();
        let adapter = client.into_reqwest_adapter((reqwest::Method::GET, url));
        assert_eq!(
            adapter.retrieve_meta().await.unwrap().filename,
            Some("test.txt".to_owned())
        );
    }

    #[tokio::test]
    async fn test_is_range_stream_available() {
        let (port, _) = http_server::create_http_server().await.unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/range")).unwrap();
        let client = local_client();
        let adapter = client.into_reqwest_adapter((reqwest::Method::GET, url));
        assert!(
            adapter.is_range_stream_available().await,
            "range stream should be available"
        );

        let url = Url::parse(&format!("http://localhost:{port}/no_range")).unwrap();
        let client = local_client();
        let adapter = client.into_reqwest_adapter((reqwest::Method::GET, url));
        assert!(
            !adapter.is_range_stream_available().await,
            "range stream should not be available"
        );
    }

    #[tokio::test]
    async fn test_full_stream() {
        let content_size: u64 = 1024 * 1024;
        let (port, _) = http_server::create_http_server_with_file_size(content_size as usize)
            .await
            .unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/no_range")).unwrap();
        let client = local_client();
        let adapter = client.into_reqwest_adapter((reqwest::Method::GET, url));
        let mut stream = adapter.full_stream().await.unwrap().body;
        let mut bytes = bytes::BytesMut::new();
        while let Some(item) = stream.next().await {
            bytes.extend_from_slice(&item.unwrap());
        }
        assert_eq!(bytes.len(), content_size as usize);
    }

    #[tokio::test]
    async fn test_range_stream() {
        let (port, _) = http_server::create_http_server().await.unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/range")).unwrap();
        let client = local_client();
        let adapter = client.into_reqwest_adapter((reqwest::Method::GET, url));
        let mut stream = adapter.range_stream(0, 100).await.unwrap();
        let mut bytes = bytes::BytesMut::new();
        while let Some(item) = stream.next().await {
            bytes.extend_from_slice(&item.unwrap());
        }
        assert_eq!(bytes.len(), 100);
    }
}
