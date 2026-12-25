//! What is left of a request when its answer is known before all of it was read.
//!
//! Who may not ask is refused by the head of a request alone, and is told so at once. It
//! is still sending then, and it reads the answer when it has sent everything. A
//! connection that closes in between is one that broke off to it, and it never learns
//! that it was refused, or why. So this one stays open behind the answer until the rest
//! has come, which nobody keeps.

use crate::wire;
use axum::body::{Body, Bytes};
use axum::http::header;
use axum::response::Response;
use futures_util::{stream, StreamExt};
use hyper::body::{Body as Parts, Frame, SizeHint};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

/// How long the rest of a request is waited for.
const PATIENCE: Duration = Duration::from_secs(10);

/// The body of a request, once whoever answered it has let go of it.
#[derive(Clone, Default)]
pub struct Unread(Arc<Mutex<Option<Body>>>);

/// The body of a request, which goes to [`Unread`] unless it is read to its end.
struct Lent {
    body: Body,
    to: Unread,
}

impl Unread {
    /// `body` as it is given to whoever answers.
    pub fn lend(&self, body: Body) -> Body {
        let to = self.clone();
        Body::new(Lent { body, to })
    }

    /// The answer as it goes out: the connection ends after it, and after what is left.
    pub fn follows(self, answer: Response) -> Response {
        let left = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(left) = left else {
            return answer;
        };
        let (mut head, said) = answer.into_parts();
        // It would be over at its last byte.
        head.headers.remove(header::CONTENT_LENGTH);
        let rest = stream::once(read_off(left)).filter_map(|()| std::future::ready(None));
        let said = said.into_data_stream().chain(rest);
        Response::from_parts(head, Body::from_stream(said))
    }
}

/// Reads what somebody still sends, up to the largest request there can be.
async fn read_off(body: Body) {
    let mut parts = body.into_data_stream();
    let reads = async {
        let mut most = wire::PUSH_MAX;
        while let Some(Ok(part)) = parts.next().await {
            match most.checked_sub(part.len()) {
                Some(rest) => most = rest,
                None => break,
            }
        }
    };
    let _ = tokio::time::timeout(PATIENCE, reads).await;
}

impl Drop for Lent {
    fn drop(&mut self) {
        if !self.body.is_end_stream() {
            let body = std::mem::take(&mut self.body);
            *self.to.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(body);
        }
    }
}

impl Parts for Lent {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
