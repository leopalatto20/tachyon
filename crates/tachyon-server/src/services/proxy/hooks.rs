use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use bytes::Bytes;
use http::{HeaderMap, Method, Request, Response, Uri};
use http_body::{Body, Frame, SizeHint};
use http_body_util::{BodyExt, Empty, Full, combinators::UnsyncBoxBody};
use hyper::body::Incoming;
use thiserror::Error;
use tokio::sync::mpsc;

/// Default maximum bytes tapped per single HTTP body stream when `TapAndPassThrough` is active.
pub const DEFAULT_WIRETAP_MAX_BYTES_PER_STREAM: usize = 4 * 1024 * 1024;

/// Boxed streaming body type used across bumped proxy responses and local handlers.
pub type ProxyBody = UnsyncBoxBody<Bytes, ProxyBodyError>;

/// Error type for streaming proxy bodies.
#[derive(Debug, Error)]
pub enum ProxyBodyError {
    #[error("hyper body stream error: {0}")]
    Hyper(#[from] hyper::Error),
    #[error("axum body stream error: {0}")]
    Axum(#[from] axum::Error),
}

/// Build an empty `ProxyBody`.
#[must_use]
pub fn empty_body() -> ProxyBody {
    Empty::<Bytes>::new().map_err(|never| match never {}).boxed_unsync()
}

/// Build a `ProxyBody` from in-memory bytes (for small local/error responses).
#[must_use]
pub fn full_body(bytes: impl Into<Bytes>) -> ProxyBody {
    Full::new(bytes.into()).map_err(|never| match never {}).boxed_unsync()
}

/// Wrap a streaming `hyper::body::Incoming` directly into a zero-buffer `ProxyBody`.
#[must_use]
pub fn incoming_body(incoming: Incoming) -> ProxyBody {
    incoming.map_err(ProxyBodyError::Hyper).boxed_unsync()
}

/// Metadata passed to [`ProxyHook::decide`] for each decrypted L7 request inside a bumped tunnel.
#[derive(Clone, Debug)]
pub struct InterceptContext {
    pub job_id: i64,
    pub host: String,
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
}

/// Async local responder invoked when a hook returns [`InterceptDisposition::RespondLocal`].
pub type LocalResponderFuture = Pin<Box<dyn Future<Output = Response<ProxyBody>> + Send>>;

/// Handler producing a local HTTP response without contacting upstream.
pub enum LocalResponder {
    Immediate(Response<ProxyBody>),
    Async(Box<dyn FnOnce(Request<Incoming>) -> LocalResponderFuture + Send>),
}

impl LocalResponder {
    /// Return a prebuilt `Response<ProxyBody>` immediately.
    #[must_use]
    pub fn immediate(response: Response<ProxyBody>) -> Self {
        Self::Immediate(response)
    }

    /// Invoke an async handler that may stream or consume the incoming request body.
    #[must_use]
    pub fn handler<F, Fut>(f: F) -> Self
    where
        F: FnOnce(Request<Incoming>) -> Fut + Send + 'static,
        Fut: Future<Output = Response<ProxyBody>> + Send + 'static,
    {
        Self::Async(Box::new(move |req| Box::pin(f(req))))
    }

    pub async fn respond(self, request: Request<Incoming>) -> Response<ProxyBody> {
        match self {
            Self::Immediate(response) => response,
            Self::Async(handler) => handler(request).await,
        }
    }
}

/// Direction of a wiretapped byte chunk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WiretapDirection {
    Request,
    Response,
}

/// Metadata describing a single wiretapped HTTP request or response body stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WiretapStreamMeta {
    pub job_id: i64,
    pub host: String,
    pub method: String,
    pub path: String,
    pub direction: WiretapDirection,
    pub content_encoding: Option<String>,
    pub content_type: Option<String>,
}

/// Payload kind for a wiretapped stream event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WiretapKind {
    /// Raw data frame bytes streamed from the HTTP body.
    Chunk(Bytes),
    /// Explicit end-of-stream framing emitted once the HTTP body finishes or is dropped.
    EndOfStream {
        /// Number of chunks dropped on this stream due to backpressure or per-stream byte capping.
        dropped_chunks: u64,
        /// Whether this stream hit `max_bytes_per_stream` and truncated further bytes.
        truncated: bool,
    },
}

/// Non-blocking event emitted by [`InterceptDisposition::TapAndPassThrough`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WiretapEvent {
    pub stream_id: u64,
    pub job_id: i64,
    pub host: String,
    pub method: String,
    pub path: String,
    pub direction: WiretapDirection,
    pub content_encoding: Option<String>,
    pub content_type: Option<String>,
    pub kind: WiretapKind,
}

impl WiretapEvent {
    /// Return the tapped chunk bytes when this event is [`WiretapKind::Chunk`].
    #[must_use]
    pub fn chunk(&self) -> Option<&Bytes> {
        match &self.kind {
            WiretapKind::Chunk(bytes) => Some(bytes),
            WiretapKind::EndOfStream { .. } => None,
        }
    }
}

/// Bounded, non-blocking wiretap sink attached to a streaming passthrough request/response.
#[derive(Clone)]
pub struct WiretapHandle {
    tx: mpsc::Sender<WiretapEvent>,
    max_bytes_per_stream: usize,
    tap_request: bool,
    tap_response: bool,
    next_stream_id: Arc<AtomicU64>,
    dropped_chunks: Arc<AtomicU64>,
}

impl WiretapHandle {
    /// Create a bounded wiretap handle backed by an `mpsc::Sender`.
    #[must_use]
    pub fn new(tx: mpsc::Sender<WiretapEvent>) -> Self {
        Self {
            tx,
            max_bytes_per_stream: DEFAULT_WIRETAP_MAX_BYTES_PER_STREAM,
            tap_request: true,
            tap_response: false,
            next_stream_id: Arc::new(AtomicU64::new(1)),
            dropped_chunks: Arc::new(AtomicU64::new(0)),
        }
    }

    #[must_use]
    pub fn with_max_bytes_per_stream(mut self, max_bytes: usize) -> Self {
        self.max_bytes_per_stream = max_bytes;
        self
    }

    #[must_use]
    pub fn with_directions(mut self, tap_request: bool, tap_response: bool) -> Self {
        self.tap_request = tap_request;
        self.tap_response = tap_response;
        self
    }

    #[must_use]
    pub fn tap_request(&self) -> bool {
        self.tap_request
    }

    #[must_use]
    pub fn tap_response(&self) -> bool {
        self.tap_response
    }

    #[must_use]
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped_chunks.load(Ordering::Relaxed)
    }

    /// Wrap `body` so each streamed data frame is non-blockingly copied to the wiretap channel
    /// up to `max_bytes_per_stream`, followed by an explicit [`WiretapKind::EndOfStream`] marker,
    /// never stalling or buffering upstream delivery.
    #[must_use]
    pub fn wrap_body<B>(&self, body: B, meta: WiretapStreamMeta) -> TappedBody<B> {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        TappedBody {
            inner: body,
            tx: self.tx.clone(),
            stream_id,
            meta,
            remaining_bytes: self.max_bytes_per_stream,
            stream_dropped_chunks: 0,
            truncated: false,
            eos_sent: false,
            dropped_chunks: Arc::clone(&self.dropped_chunks),
        }
    }
}

/// Zero-buffer `http_body::Body` adapter that taps data frames non-blockingly via `try_send`
/// and emits [`WiretapKind::EndOfStream`] on stream completion or drop.
pub struct TappedBody<B> {
    inner: B,
    tx: mpsc::Sender<WiretapEvent>,
    stream_id: u64,
    meta: WiretapStreamMeta,
    remaining_bytes: usize,
    stream_dropped_chunks: u64,
    truncated: bool,
    eos_sent: bool,
    dropped_chunks: Arc<AtomicU64>,
}

impl<B> TappedBody<B> {
    fn build_event(&self, kind: WiretapKind) -> WiretapEvent {
        WiretapEvent {
            stream_id: self.stream_id,
            job_id: self.meta.job_id,
            host: self.meta.host.clone(),
            method: self.meta.method.clone(),
            path: self.meta.path.clone(),
            direction: self.meta.direction,
            content_encoding: self.meta.content_encoding.clone(),
            content_type: self.meta.content_type.clone(),
            kind,
        }
    }

    fn emit_end_of_stream(&mut self) {
        if self.eos_sent {
            return;
        }
        self.eos_sent = true;
        let event = self.build_event(WiretapKind::EndOfStream {
            dropped_chunks: self.stream_dropped_chunks,
            truncated: self.truncated,
        });
        if self.tx.try_send(event).is_err() {
            self.dropped_chunks.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl<B> Drop for TappedBody<B> {
    fn drop(&mut self) {
        self.emit_end_of_stream();
    }
}

impl<B> Unpin for TappedBody<B> where B: Unpin {}

impl<B> Body for TappedBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref()
                    && !data.is_empty()
                {
                    if this.remaining_bytes > 0 {
                        let take = data.len().min(this.remaining_bytes);
                        this.remaining_bytes -= take;
                        if take < data.len() {
                            this.truncated = true;
                            this.stream_dropped_chunks = this.stream_dropped_chunks.saturating_add(1);
                            this.dropped_chunks.fetch_add(1, Ordering::Relaxed);
                        }
                        let event = this.build_event(WiretapKind::Chunk(data.slice(..take)));
                        if this.tx.try_send(event).is_err() {
                            this.stream_dropped_chunks = this.stream_dropped_chunks.saturating_add(1);
                            this.dropped_chunks.fetch_add(1, Ordering::Relaxed);
                        }
                    } else {
                        this.truncated = true;
                        this.stream_dropped_chunks = this.stream_dropped_chunks.saturating_add(1);
                        this.dropped_chunks.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(None) => {
                this.emit_end_of_stream();
                Poll::Ready(None)
            }
            Poll::Ready(Some(Err(err))) => {
                this.emit_end_of_stream();
                Poll::Ready(Some(Err(err)))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Decision returned by a [`ProxyHook`] for a single L7 request inside a bumped tunnel.
pub enum InterceptDisposition {
    /// Handle the request locally without contacting upstream (e.g., local cache substitution).
    RespondLocal(LocalResponder),
    /// Stream request and response transparently upstream in bounded memory (e.g., `ArtifactService`).
    PassThrough,
    /// Stream transparently upstream while non-blockingly tapping chunks into a bounded sink (e.g., step logs).
    TapAndPassThrough(WiretapHandle),
}

/// Extensible L7 route-interception hook evaluated inside bumped HTTPS tunnels.
pub trait ProxyHook: Send + Sync {
    fn decide(&self, ctx: &InterceptContext) -> InterceptDisposition;
}

/// Ordered chain of [`ProxyHook`]s; the first non-`PassThrough` disposition wins.
#[derive(Clone, Default)]
pub struct ProxyHookChain {
    hooks: Arc<Vec<Arc<dyn ProxyHook>>>,
}

impl ProxyHookChain {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_hooks(hooks: Vec<Arc<dyn ProxyHook>>) -> Self {
        Self { hooks: Arc::new(hooks) }
    }

    #[must_use]
    pub fn with_hook(mut self, hook: Arc<dyn ProxyHook>) -> Self {
        let mut next = (*self.hooks).clone();
        next.push(hook);
        self.hooks = Arc::new(next);
        self
    }

    #[must_use]
    pub fn decide(&self, ctx: &InterceptContext) -> InterceptDisposition {
        for hook in self.hooks.iter() {
            match hook.decide(ctx) {
                InterceptDisposition::PassThrough => continue,
                other => return other,
            }
        }
        InterceptDisposition::PassThrough
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use tokio::sync::mpsc;

    use super::{WiretapDirection, WiretapHandle, WiretapKind, WiretapStreamMeta};

    #[tokio::test]
    async fn wiretap_streams_non_blockingly_and_enforces_byte_bound() {
        let (tx, mut rx) = mpsc::channel(4);
        let handle = WiretapHandle::new(tx)
            .with_max_bytes_per_stream(5)
            .with_directions(true, false);

        let body = handle.wrap_body(
            Full::new(Bytes::from_static(b"hello world")),
            WiretapStreamMeta {
                job_id: 42,
                host: "pipelines.actions.githubusercontent.com".to_owned(),
                method: "POST".to_owned(),
                path: "/logs".to_owned(),
                direction: WiretapDirection::Request,
                content_encoding: Some("gzip".to_owned()),
                content_type: Some("application/octet-stream".to_owned()),
            },
        );

        let collected = body.collect().await.expect("collect").to_bytes();
        // Upstream still receives the full untouched payload.
        assert_eq!(collected, Bytes::from_static(b"hello world"));

        // Wiretap receiver gets at most max_bytes_per_stream (5 bytes), followed by EndOfStream.
        let event = rx.recv().await.expect("tapped event");
        assert_eq!(event.job_id, 42);
        assert_eq!(event.stream_id, 1);
        assert_eq!(event.content_encoding.as_deref(), Some("gzip"));
        assert_eq!(event.content_type.as_deref(), Some("application/octet-stream"));
        assert_eq!(event.chunk(), Some(&Bytes::from_static(b"hello")));

        let eos = rx.recv().await.expect("eos event");
        assert_eq!(eos.stream_id, 1);
        assert_eq!(
            eos.kind,
            WiretapKind::EndOfStream {
                dropped_chunks: 1,
                truncated: true,
            }
        );
        assert_eq!(handle.dropped_chunks(), 1);
    }

    #[tokio::test]
    async fn wiretap_never_stalls_when_consumer_channel_is_full_or_closed() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx); // Closed consumer must never stall upstream!
        let handle = WiretapHandle::new(tx);

        let body = handle.wrap_body(
            Full::new(Bytes::from_static(b"step log line\n")),
            WiretapStreamMeta {
                job_id: 7,
                host: "pipelines.actions.githubusercontent.com".to_owned(),
                method: "POST".to_owned(),
                path: "/logs".to_owned(),
                direction: WiretapDirection::Request,
                content_encoding: None,
                content_type: Some("text/plain".to_owned()),
            },
        );

        let collected = body.collect().await.expect("collect").to_bytes();
        assert_eq!(collected, Bytes::from_static(b"step log line\n"));
        assert!(handle.dropped_chunks() >= 1);
    }
}
