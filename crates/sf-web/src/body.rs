//! Reads what a handler left of the request body before the answer goes out.
//!
//! A server that answers and closes while the body is still arriving resets the connection, and
//! the client may lose the answer. That happens to endpoints without a body and to requests
//! refused early, whenever a client sends the headers and the body separately.

use axum::{
    body::{Body, BodyDataStream, Bytes},
    extract::Request,
    middleware::Next,
    response::Response,
};
use futures_util::{Stream, StreamExt};
use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

/// How long to wait for a body that no handler asked for.
const PATIENCE: Duration = Duration::from_secs(5);

/// The body, readable by the handler first and by [`read_rest`] afterwards.
#[derive(Clone)]
struct Shared(Arc<Mutex<BodyDataStream>>);

impl Stream for Shared {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut body = self.0.lock().unwrap_or_else(|e| e.into_inner());
        body.poll_next_unpin(context)
    }
}

/// For every route. Larger remains than one allowed request are not read.
pub async fn read_rest(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let mut rest = Shared(Arc::new(Mutex::new(body.into_data_stream())));
    let request = Request::from_parts(parts, Body::from_stream(rest.clone()));
    let response = next.run(request).await;
    let read = async {
        let mut size = 0;
        while let Some(Ok(chunk)) = rest.next().await {
            size += chunk.len();
            if size > crate::api::MAX_BODY {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(PATIENCE, read).await;
    response
}
