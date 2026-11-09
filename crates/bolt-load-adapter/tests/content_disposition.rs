//! Metadata decisions on actual wire responses, including repeated field lines.

#![cfg(any(feature = "reqwest", feature = "ureq2"))]

use bolt_load_adapter::DecodeError;
use bolt_load_core::adapter::{AdapterError, BoltLoadAdapter, UnretryableError};
use bolt_load_tests::adapter::disposition::{BODY, serve};
use pretty_assertions::assert_eq;
use url::Url;

#[cfg(feature = "reqwest")]
fn asynchronous(url: &Url) -> bolt_load_adapter::reqwest::ReqwestAdapter {
    use bolt_load_adapter::reqwest::IntoReqwestAdapter;
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .into_reqwest_adapter((reqwest::Method::GET, url.clone()))
}

#[cfg(feature = "ureq2")]
fn blocking(url: &Url) -> bolt_load_adapter::ureq2::UreqAdapter {
    use bolt_load_adapter::ureq2::IntoUreqAdapter;
    ureq2::Agent::new().into_ureq_adapter(("get", url.clone()))
}

fn address(port: u16) -> Url {
    Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap()
}

async fn check(adapter: impl BoltLoadAdapter, expected: Option<&str>, lines: &[&[u8]]) {
    let meta = adapter.retrieve_meta().await.unwrap();
    assert_eq!(meta.filename.as_deref(), expected, "{lines:?}");
    assert_eq!(meta.content_size, BODY.len() as u64);
}

#[tokio::test]
async fn tc2231_metadata() {
    for (id, bytes, expected) in bolt_load_tests::adapter::tc2231::CASES {
        let (port, server) = serve(&[bytes], None).await.unwrap();
        let url = address(port);
        #[cfg(feature = "reqwest")]
        assert_eq!(
            asynchronous(&url)
                .retrieve_meta()
                .await
                .unwrap()
                .filename
                .as_deref(),
            expected.suggested(),
            "reqwest {id}"
        );
        #[cfg(feature = "ureq2")]
        assert_eq!(
            blocking(&url)
                .retrieve_meta()
                .await
                .unwrap()
                .filename
                .as_deref(),
            expected.suggested(),
            "ureq2 {id}"
        );
        server.abort();
    }
}

#[tokio::test]
async fn metadata_from_head() {
    let cases: &[(&[&[u8]], Option<&str>)] = &[
        (&[], None),
        (&[b"attachment;filename*=UTF-8''%C3%B1"], Some("ñ")),
        (&[b"inline;filename=abc;filename*=UTF-8''%C3%B1"], Some("ñ")),
        (&[b"inline;filename*=UTF-8''%C3%B1;filename=abc"], Some("ñ")),
        (&[b"inline;filename*=ISO-8859-1''%F1"], Some("ñ")),
        (
            &[b"attachment;filename*=UTF-8''%E4;filename=ok"],
            Some("ok"),
        ),
        (&[b"attachment;filename*=GBK''%D6%D0"], None),
        (&[b"attachment;filename=b;filename*=GBK''%D6%D0"], Some("b")),
        (
            &[b"attachment;filename*=UTF-8''%;filename=file"],
            Some("file"),
        ),
        (&[b"attachment;filename*=UTF-8'';filename=\"\""], None),
        (&[b"attachment;;filename=ok;"], Some("ok")),
        (&[b"attachment;filename=\"a,b\""], Some("a,b")),
        (&[b"attachment;filename=a, inline"], None),
        (&[b"attachment;filename=a;FILENAME=a"], None),
        (&[b"attachment;filename=a", b"inline;filename=b"], None),
        (&[b"inline;filename=\"\xff\""], None),
        (
            &[b"inline;filename=\"\xff\"", b"attachment;filename=a"],
            None,
        ),
        (
            &[b"attachment;filename=a", b"inline;filename=\"\xff\""],
            None,
        ),
    ];
    for &(lines, expected) in cases {
        let (port, server) = serve(lines, None).await.unwrap();
        let url = address(port);
        #[cfg(feature = "reqwest")]
        check(asynchronous(&url), expected, lines).await;
        #[cfg(feature = "ureq2")]
        check(blocking(&url), expected, lines).await;
        server.abort();
    }
}

#[tokio::test]
async fn unreadable_plain_bytes_beside_a_valid_extension() {
    let lines: &[&[u8]] = &[b"attachment;filename=\"\xff\";filename*=UTF-8''ok"];
    let (port, server) = serve(lines, None).await.unwrap();
    let url = address(port);
    #[cfg(feature = "reqwest")]
    check(asynchronous(&url), Some("ok"), lines).await;
    // ureq 2 cannot expose a non-ASCII field through header().
    #[cfg(feature = "ureq2")]
    check(blocking(&url), None, lines).await;
    server.abort();
}

#[tokio::test]
async fn valid_probe_and_head_disagree() {
    let head: &[&[u8]] = &[b"attachment;filename=head"];
    for duplicate in [false, true] {
        let probe: Vec<&[u8]> =
            vec![b"inline;filename*=UTF-8''probe"; if duplicate { 2 } else { 1 }];
        let (port, server) = serve(head, Some(&probe)).await.unwrap();
        let url = address(port);
        #[cfg(feature = "reqwest")]
        check(asynchronous(&url), (!duplicate).then_some("probe"), &probe).await;
        #[cfg(feature = "ureq2")]
        check(blocking(&url), Some("head"), head).await;
        server.abort();
    }
}

fn extra(label: &str, bytes: &[u8]) -> Result<String, DecodeError> {
    assert_eq!(label, "GBK");
    match bytes {
        b"\xd6\xd0" => Ok("中".to_owned()),
        _ => Err(DecodeError::InvalidBytes),
    }
}

#[tokio::test]
async fn custom_decoders_and_cached_metadata() {
    for (suffix, name) in [("%D6%D0", "中"), ("%D6", "a")] {
        let field = format!("attachment;filename=a;filename*=GBK''{suffix}");
        let lines = &[field.as_bytes()];
        let (port, server) = serve(lines, None).await.unwrap();
        let url = address(port);
        #[cfg(feature = "reqwest")]
        {
            let adapter = asynchronous(&url);
            check(adapter.clone(), Some("a"), lines).await;
            check(
                adapter.clone().with_filename_decoder(extra),
                Some(name),
                lines,
            )
            .await;
            check(adapter, Some("a"), lines).await;
        }
        #[cfg(feature = "ureq2")]
        {
            let adapter = blocking(&url);
            let meta = adapter.retrieve_meta().await.unwrap();
            assert_eq!(meta.filename.as_deref(), Some("a"));
            check(adapter.with_filename_decoder(extra), Some(name), lines).await;
        }
        server.abort();
    }
}

#[tokio::test]
async fn attonly403_does_not_make_an_error_a_download() {
    fn assert_forbidden<T>(result: Result<T, AdapterError>) {
        assert!(matches!(
            result,
            Err(AdapterError::Unretryable {
                source: UnretryableError::Unauthorized { status: 403, .. }
            })
        ));
    }

    async fn check_forbidden(adapter: impl BoltLoadAdapter) {
        assert_forbidden(adapter.retrieve_meta().await);
        assert_forbidden(adapter.full_stream().await);
    }

    let (port, server) = serve(&[], None).await.unwrap();
    let url = address(port).join("403").unwrap();
    #[cfg(feature = "reqwest")]
    check_forbidden(asynchronous(&url)).await;
    #[cfg(feature = "ureq2")]
    check_forbidden(blocking(&url)).await;
    server.abort();
}
