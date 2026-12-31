//! Local metadata and download fixture with independent HEAD and probe fields.

use axum::{
    Router,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use tokio::{net::TcpListener, task::JoinHandle};

/// The bytes served by a successful full download.
pub const BODY: &[u8] = b"download name test\n";

/// Serve the supplied field lines at / and a forbidden attachment at /403.
/// With no probe fields a range request receives the full 200 response,
/// forcing a HEAD lookup. Otherwise a single-byte probe receives 206.
pub async fn serve(
    head: &[&[u8]],
    probe: Option<&[&[u8]]>,
) -> anyhow::Result<(u16, JoinHandle<()>)> {
    fn fields(lines: &[&[u8]]) -> Result<Vec<HeaderValue>, axum::http::header::InvalidHeaderValue> {
        lines
            .iter()
            .map(|bytes| HeaderValue::from_bytes(bytes))
            .collect()
    }

    let head = fields(head)?;
    let probe = probe.map(fields).transpose()?;
    let app = Router::new()
        .route(
            "/",
            get(move |request: HeaderMap| async move {
                let partial =
                    probe.filter(|_| request.get(header::RANGE).is_some_and(|v| v == "bytes=0-0"));
                let (mut response, lines) = if let Some(lines) = partial {
                    let range = format!("bytes 0-0/{}", BODY.len());
                    (
                        (
                            StatusCode::PARTIAL_CONTENT,
                            [(header::CONTENT_RANGE, range)],
                            &BODY[..1],
                        )
                            .into_response(),
                        lines,
                    )
                } else {
                    (BODY.into_response(), head)
                };
                for value in lines {
                    response
                        .headers_mut()
                        .append(header::CONTENT_DISPOSITION, value);
                }
                response
            }),
        )
        .route(
            "/403",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    [(header::CONTENT_DISPOSITION, "attachment")],
                )
            }),
        );
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("disposition test server");
    });
    Ok((port, task))
}
