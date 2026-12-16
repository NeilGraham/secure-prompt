//! The little HTTP/1.1 all programs need, on top of hyper: a server, a client,
//! and replies passed on piece by piece.
//!
//! Every request has its own connection. Requests here take seconds to minutes,
//! so a pool of open connections would save nothing noticeable.

use anyhow::{Context as _, Result, anyhow, bail};
use http_body_util::{BodyExt, Full, Limited, combinators::UnsyncBoxBody};
use hyper::{
    StatusCode, Uri,
    body::{Body as HttpBody, Frame, Incoming},
    header::{CACHE_CONTROL, CONTENT_TYPE, HOST, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Serialize;
use std::{
    convert::Infallible,
    future::Future,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

pub use hyper::{self, Method, body::Bytes, header};

pub type Request = hyper::Request<Incoming>;
pub type Response = hyper::Response<Body>;
pub type Body = UnsyncBoxBody<Bytes, Infallible>;

pub fn full(body: impl Into<Bytes>) -> Body {
    Full::new(body.into()).boxed_unsync()
}

pub fn reply(status: u16, content_type: &'static str, body: impl Into<Bytes>) -> Response {
    let mut r = Response::new(full(body));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    r.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub fn json(status: u16, value: &impl Serialize) -> Response {
    reply(status, "application/json", serde_json::to_vec(value).unwrap_or_default())
}

/// The key a request carries, in either of the ways the agents send it.
pub fn bearer(headers: &hyper::HeaderMap) -> &str {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    match get("authorization") {
        "" => get("x-api-key"),
        v => v.strip_prefix("Bearer ").unwrap_or(v),
    }
}

/// Reads a whole body, up to a limit.
pub async fn read<B>(body: B, limit: usize) -> Result<Bytes>
where
    B: HttpBody,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    Ok(Limited::new(body, limit).collect().await.map_err(|e| anyhow!(e))?.to_bytes())
}

/// The next piece of a body; none at its end.
pub async fn next(body: &mut Incoming) -> Result<Option<Bytes>> {
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame?.into_data() {
            return Ok(Some(data));
        }
    }
    Ok(None)
}

/// Reads and forgets a request's body. Without this, refusing a large upload
/// resets the connection and the client never sees why.
pub async fn discard(mut body: Incoming) {
    let _ = timeout(Duration::from_secs(20), async { while let Some(Ok(_)) = body.frame().await {} }).await;
}

/// A reply passed on as it arrives, each piece changed by `f`, which is called
/// once more without one at the end. If the reader goes away this is dropped, and
/// with it the connection it reads from, so the engine stops working at once.
pub struct Relay<F> {
    from: Option<Incoming>,
    f: F,
}

impl<F: FnMut(Option<Bytes>) -> Bytes + Send + Unpin + 'static> Relay<F> {
    pub fn body(from: Incoming, f: F) -> Body {
        Relay { from: Some(from), f }.boxed_unsync()
    }
}

impl<F: FnMut(Option<Bytes>) -> Bytes + Unpin> HttpBody for Relay<F> {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        loop {
            let Some(from) = self.from.as_mut() else {
                return Poll::Ready(None);
            };
            let piece = match ready!(Pin::new(from).poll_frame(cx)) {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => Some(data),
                    Err(_) => continue,
                },
                _ => {
                    self.from = None;
                    None
                }
            };
            let out = (self.f)(piece);
            if !out.is_empty() {
                return Poll::Ready(Some(Ok(Frame::data(out))));
            }
        }
    }
}

// --- server ---

/// The other end of a connection.
#[derive(Clone, Copy)]
pub struct Peer {
    pub ip: IpAddr,
    /// A secret value only the two ends of this TLS connection know (RFC 9266).
    /// Signing it proves who is at the other end, and cannot be replayed elsewhere.
    pub binding: [u8; 32],
}

fn binding<T>(tls: &rustls::ConnectionCommon<T>) -> Result<[u8; 32], rustls::Error> {
    tls.export_keying_material([0; 32], b"EXPORTER-fleet-proof", None)
}

/// Any two-way connection: TCP, TLS, a Unix socket, an ssh process.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Stream for T {}

pub enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
}

impl Listener {
    /// The next connection and the address it comes from.
    async fn accept(&self) -> std::io::Result<(Box<dyn Stream>, IpAddr)> {
        Ok(match self {
            Listener::Tcp(l) => {
                let (stream, from) = l.accept().await?;
                tune(&stream);
                (Box::new(stream), from.ip().to_canonical())
            }
            #[cfg(unix)]
            Listener::Unix(l) => (Box::new(l.accept().await?.0), std::net::Ipv4Addr::LOCALHOST.into()),
        })
    }
}

/// Notices within a minute or two when the other side is gone (asleep, unplugged).
fn tune(stream: &TcpStream) {
    let keepalive =
        socket2::TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(15));
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&keepalive);
    let _ = stream.set_nodelay(true);
}

/// Far more than a few users need; keeps a flood of connections from eating the memory.
const MAX_CONNECTIONS: usize = 500;

/// Answers requests for ever. Connection errors are dropped on purpose: they
/// carry users' addresses, and nothing about users is recorded.
pub async fn serve<F, R>(listener: Listener, tls: Option<Arc<rustls::ServerConfig>>, handle: F)
where
    F: Fn(Request, Peer) -> R + Clone + Send + 'static,
    R: Future<Output = Response> + Send,
{
    let tls = tls.map(TlsAcceptor::from);
    let places = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok(place) = places.clone().acquire_owned().await else {
            return;
        };
        let Ok((stream, ip)) = listener.accept().await else {
            sleep(Duration::from_millis(200)).await; // out of file handles, for example
            continue;
        };
        let (tls, handle) = (tls.clone(), handle.clone());
        tokio::spawn(async move {
            let _place = place;
            let Some(tls) = tls else {
                return answer(stream, Peer { ip, binding: [0; 32] }, handle).await;
            };
            if let Ok(Ok(stream)) = timeout(Duration::from_secs(15), tls.accept(stream)).await
                && let Ok(binding) = binding(stream.get_ref().1)
            {
                answer(stream, Peer { ip, binding }, handle).await;
            }
        });
    }
}

async fn answer<F, R>(stream: impl Stream, from: Peer, handle: F)
where
    F: Fn(Request, Peer) -> R,
    R: Future<Output = Response>,
{
    let service = service_fn(move |req| {
        let reply = handle(req, from);
        async { Ok::<_, Infallible>(reply.await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(15))
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades() // for `tunnel`
        .await;
}

/// Says yes to a CONNECT request, and passes everything on from then on.
pub fn tunnel(req: Request, mut to: TcpStream) -> Response {
    tokio::spawn(async move {
        if let Ok(from) = hyper::upgrade::on(req).await {
            let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(from), &mut to).await;
        }
    });
    Response::new(full(""))
}

// --- client ---

/// Sends requests straight to the address given: no proxy settings, no redirects.
#[derive(Clone)]
pub struct Client {
    tls: Option<TlsConnector>,
}

impl Client {
    /// For the control server and the gateways: always TLS, whatever the URL says,
    /// to a server whose CA has this fingerprint.
    pub fn pinned(ca: &str) -> Result<Self> {
        Ok(Self { tls: Some(crate::tls::client(ca)?.into()) })
    }

    /// For services on this computer or behind an SSH tunnel.
    pub fn plain() -> Self {
        Self { tls: None }
    }

    /// Connects to the server in `url`.
    pub async fn connect(&self, url: &Uri) -> Result<Connection> {
        if self.tls.is_none() && url.scheme_str() != Some("http") {
            bail!("only http:// addresses work here");
        }
        let host = url.host().context("no host in the address")?.trim_matches(['[', ']']).to_string();
        let port = url.port_u16().unwrap_or(if self.tls.is_some() { 443 } else { 80 });
        timeout(Duration::from_secs(15), async {
            let tcp = TcpStream::connect((host.as_str(), port)).await?;
            tune(&tcp);
            let Some(tls) = &self.tls else {
                return Ok(Connection::new(tcp, ()));
            };
            let stream = tls.connect(host.clone().try_into()?, tcp).await?;
            let binding = binding(stream.get_ref().1)?;
            Ok(Connection { binding, ..Connection::new(stream, ()) })
        })
        .await
        .context("no answer")?
    }

    /// Connects and sends. `req` has a full URL.
    pub async fn send<B>(&self, req: hyper::Request<B>) -> Result<hyper::Response<Incoming>>
    where
        B: HttpBody<Data = Bytes> + Send + Unpin + 'static,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        self.connect(req.uri()).await?.send(req).await
    }
}

/// An open connection, good for one request.
pub struct Connection {
    stream: Box<dyn Stream>,
    /// Dropped when the connection ends.
    keep: Box<dyn Send>,
    /// See `Peer`.
    pub binding: [u8; 32],
}

impl Connection {
    pub fn new(stream: impl Stream, keep: impl Send + 'static) -> Self {
        Self { stream: Box::new(stream), keep: Box::new(keep), binding: [0; 32] }
    }

    /// Sends a request with a full URL and waits for the start of the reply.
    pub async fn send<B>(self, mut req: hyper::Request<B>) -> Result<hyper::Response<Incoming>>
    where
        B: HttpBody<Data = Bytes> + Send + Unpin + 'static,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let Self { stream, keep, .. } = self;
        let authority = req.uri().authority().context("no host in the address")?.as_str().parse()?;
        req.headers_mut().insert(HOST, authority);
        let path = req.uri().path_and_query().map_or("/", |p| p.as_str()).parse::<Uri>()?;
        *req.uri_mut() = path;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            let _ = connection.await;
            drop(keep);
        });
        Ok(sender.send_request(req).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    async fn start<F, R>(handle: F) -> String
    where
        F: Fn(Request, Peer) -> R + Clone + Send + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(serve(Listener::Tcp(listener), None, handle));
        url
    }

    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// When the client hangs up, work for it stops, also while it has had no reply yet.
    #[tokio::test]
    async fn hanging_up_cancels() {
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        let url = start(move |_, _| {
            let flag = Flag(flag.clone());
            async move {
                sleep(Duration::from_secs(600)).await;
                drop(flag);
                json(200, &1)
            }
        })
        .await;
        let get = || hyper::Request::get(&url).body(full("")).unwrap();
        assert!(timeout(Duration::from_millis(300), Client::plain().send(get())).await.is_err());
        sleep(Duration::from_millis(300)).await;
        assert!(stopped.load(Ordering::SeqCst), "the handler still runs");
    }

    #[tokio::test]
    async fn refusing_a_large_upload_still_says_why() {
        let url = start(|req, _| async {
            discard(req.into_body()).await;
            json(503, &"busy")
        })
        .await;
        let req = hyper::Request::post(&url).body(full(vec![b'x'; 5 << 20])).unwrap();
        let reply = Client::plain().send(req).await.unwrap();
        assert_eq!(reply.status(), 503);
        assert_eq!(read(reply.into_body(), 100).await.unwrap(), "\"busy\"");
    }

    #[tokio::test]
    async fn limits_and_schemes() {
        assert!(read(full(vec![0; 11]), 10).await.is_err());
        assert!(read(full(vec![0; 10]), 10).await.is_ok());
        let req = hyper::Request::get("https://127.0.0.1:1/").body(full("")).unwrap();
        assert!(Client::plain().send(req).await.is_err());
    }
}
