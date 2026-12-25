//! Axum's multipart parser polls its source until Pending before inspecting
//! buffered fields. On a fast link, thousands of small fields before a large
//! file can otherwise prefetch hundreds of MiB. Let the parser try its own
//! buffer first, and grant one wire read only when parsing needs more data.
use super::{ApiError, ApiResult};
use axum::{
    body::Body,
    extract::{multipart::MultipartError, FromRequest, Multipart, Request},
};
use futures_util::{stream, StreamExt};
use std::{
    future::{poll_fn, Future},
    pin::pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        Arc,
    },
    task::Poll,
};

#[derive(Default)]
pub(super) struct Demand {
    request: AtomicBool,
    fetched: AtomicUsize,
}

impl Demand {
    pub async fn multipart(req: Request) -> ApiResult<(Arc<Self>, Multipart)> {
        let (parts, body) = req.into_parts();
        let mut input = body.into_data_stream();
        let control = Arc::new(Self::default());
        let gate = control.clone();
        let paced = stream::poll_fn(move |cx| {
            if !gate.request.load(Relaxed) {
                return Poll::Pending;
            }
            let next = input.poll_next_unpin(cx);
            if let Poll::Ready(Some(Ok(bytes))) = &next {
                gate.request.store(false, Relaxed);
                gate.fetched.fetch_add(bytes.len(), Relaxed);
            }
            next
        });
        let req = Request::from_parts(parts, Body::from_stream(paced));
        let body = Multipart::from_request(req, &())
            .await
            .map_err(|_| ApiError::bad("需要 multipart/form-data 上传"))?;
        Ok((control, body))
    }

    pub async fn read<T>(
        &self,
        read: impl Future<Output = Result<T, MultipartError>>,
    ) -> ApiResult<T> {
        self.request.store(false, Relaxed);
        self.fetched.store(0, Relaxed);
        let mut read = pin!(read);
        let parse = poll_fn(|cx| match read.as_mut().poll(cx) {
            Poll::Ready(out) => Poll::Ready(out.map_err(super::files::malformed)),
            Poll::Pending => {
                // Bound a single unterminated multipart header/preamble as
                // well. A legitimate large file returns chunks incrementally.
                if self.fetched.load(Relaxed) > 1024 * 1024 {
                    return Poll::Ready(Err(ApiError::bad("表单头过长或缺少有效的分隔符")));
                }
                if !self.request.swap(true, Relaxed) {
                    // The underlying stream was intentionally paused. Once
                    // granted, a network Pending registers its own waker.
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(60), parse)
            .await
            .map_err(|_| ApiError(axum::http::StatusCode::REQUEST_TIMEOUT, "上传超时".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    #[tokio::test]
    async fn ready_wire_does_not_read_ahead_over_unconsumed_fields() {
        let polls = Arc::new(AtomicUsize::new(0));
        let seen = polls.clone();
        let frame = Bytes::from(
            "--part\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nx\r\n".repeat(128),
        );
        let wire = stream::iter((0..512).map(move |_| {
            seen.fetch_add(1, Relaxed);
            Ok::<_, std::io::Error>(frame.clone())
        }));
        let req = Request::post("/")
            .header("content-type", "multipart/form-data; boundary=part")
            .body(Body::from_stream(wire))
            .unwrap();
        let (gate, mut body) = Demand::multipart(req).await.unwrap();
        for _ in 0..120 {
            let mut field = gate.read(body.next_field()).await.unwrap().unwrap();
            assert_eq!(
                gate.read(field.chunk()).await.unwrap().unwrap().as_ref(),
                b"x"
            );
            assert!(gate.read(field.chunk()).await.unwrap().is_none());
        }
        assert_eq!(polls.load(Relaxed), 1);
    }
}
