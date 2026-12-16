//! The agent's only way to the model: a small server on this computer that passes
//! the allowed calls on to the chosen PC and adds what is needed to get in there.

use crate::{
    config, internet,
    pcs::{Pc, Way},
    server::Server,
    ssh::{Ssh, Tunnel},
    usage,
};
use anyhow::Result;
use fleet_common::{
    api::{PASSED_ON, SESSION, allowed},
    http::{self, Relay, Request, Response, header, hyper},
    same, sign,
};
use std::{sync::Arc, time::Duration};

/// An agent is given these; everything else it knows about the model PC is the model.
pub struct Proxy {
    /// The key the agent must show, so other programs here cannot use the proxy.
    pub key: String,
    pub pc: String,
    way: Link,
    /// If the agent may use the internet: the search service, if there is one.
    internet: Option<Option<String>>,
}

enum Link {
    Gateway { server: Arc<Server>, url: String },
    Ssh(Box<Tunnel>),
}

impl Proxy {
    /// Opens the way to a PC. Also returns the size of the model's context.
    pub async fn open(pc: &Pc, ssh: &Ssh, internet: Option<Option<String>>) -> Result<(Self, u64)> {
        let (way, context) = match &pc.way {
            Way::Gateway { url, server, .. } => {
                (Link::Gateway { server: server.clone(), url: url.clone() }, pc.context)
            }
            Way::Ssh(to) => {
                eprintln!("Loading the model on {} (about 15 seconds)...", pc.name);
                let tunnel = ssh.open(&to.host).await?;
                let context = tunnel.context;
                (Link::Ssh(Box::new(tunnel)), context)
            }
        };
        let key = fleet_common::hex(&fleet_common::random::<24>());
        Ok((Self { key, pc: pc.name.clone(), way, internet }, if context > 0 { context } else { 65536 }))
    }

    /// The address to give to a program in the sandbox for web search, if it has that.
    pub fn search_address(&self, url: &str) -> Option<String> {
        self.internet.as_ref()?.as_ref()?;
        Some(format!("{url}/{}", self.key))
    }

    /// A request for the internet, from the sandbox.
    async fn go_out(&self, req: Request) -> Response {
        let no = |status, why: &'static str| http::reply(status, "text/plain; charset=utf-8", why);
        let Some(search) = &self.internet else { return no(403, "spr's sandbox has no internet\n") };
        if req.method() == hyper::Method::CONNECT {
            let shown = req.headers().get(header::PROXY_AUTHORIZATION).map_or(&b""[..], |v| v.as_bytes());
            let wanted = format!("Basic {}", sign::encode_standard(format!("spr:{}", self.key).as_bytes()));
            return match same(shown, wanted.as_bytes()) {
                true => internet::connect(req).await,
                false => {
                    // git shows the key only after being asked for it like this.
                    let mut ask = no(407, "not your proxy\n");
                    ask.headers_mut()
                        .insert(header::PROXY_AUTHENTICATE, header::HeaderValue::from_static("Basic realm=\"spr\""));
                    ask
                }
            };
        }
        let query = req.uri().query().unwrap_or("").to_string();
        let mine = req.uri().scheme().is_none()
            && same(req.uri().path().as_bytes(), format!("/{}/search", self.key).as_bytes());
        let (true, Some(search)) = (mine, search) else {
            return no(403, "spr's sandbox passes on https:// addresses only\n");
        };
        let ask = async {
            let req = hyper::Request::get(format!("{search}/search?{query}")).body(http::full(""))?;
            anyhow::Ok(http::read(http::Client::plain().send(req).await?.into_body(), 8 << 20).await?)
        };
        match tokio::time::timeout(Duration::from_secs(25), ask).await {
            Ok(Ok(found)) => http::reply(200, "application/json", found),
            _ => no(502, "the search service does not answer\n"),
        }
    }

    pub async fn answer(self: Arc<Self>, req: Request) -> Response {
        // What is meant for the internet, and not for the model.
        let search = req.uri().path().ends_with("/search") && req.method() == hyper::Method::GET;
        if req.method() == hyper::Method::CONNECT || req.uri().scheme().is_some() || search {
            return self.go_out(req).await;
        }
        let (head, body) = req.into_parts();
        let refuse = |status, why: String| http::reply(status, "text/plain; charset=utf-8", why);
        if !same(http::bearer(&head.headers).as_bytes(), self.key.as_bytes()) {
            http::discard(body).await;
            return refuse(401, "not your proxy".into());
        }
        if !allowed(head.method.as_str(), head.uri.path()) {
            http::discard(body).await;
            return refuse(404, "not available through spr".into());
        }
        let path = head.uri.path_and_query().map_or("/", |p| p.as_str());
        let started = std::time::Instant::now();
        let reply = tokio::time::timeout(Duration::from_secs(30 * 60), self.pass_on(&head, path, body)).await;
        let reply = match reply.unwrap_or_else(|_| Err(anyhow::anyhow!("no answer"))) {
            Ok(reply) => reply,
            Err(e) => return refuse(502, format!("cannot reach {}: {e:#}", self.pc)),
        };
        let (from, body) = reply.into_parts();
        let mut record = (head.method == hyper::Method::POST)
            .then(|| usage::Record::new(&self.pc, head.uri.path(), from.status.as_u16(), started));
        let mut out = Response::new(Relay::body(body, move |piece| {
            let piece = piece.unwrap_or_default();
            if let Some(r) = &mut record {
                r.add(&piece);
            }
            piece
        }));
        *out.status_mut() = from.status;
        for name in [header::CONTENT_TYPE, header::RETRY_AFTER] {
            if let Some(v) = from.headers.get(&name) {
                out.headers_mut().insert(name, v.clone());
            }
        }
        out
    }

    async fn pass_on(
        &self,
        head: &hyper::http::request::Parts,
        path: &str,
        body: hyper::body::Incoming,
    ) -> Result<hyper::Response<hyper::body::Incoming>> {
        let mut req = hyper::Request::new(body);
        *req.method_mut() = head.method.clone();
        for name in PASSED_ON.into_iter().chain(SESSION) {
            if let Some(v) = head.headers.get(name) {
                req.headers_mut().insert(name, v.clone());
            }
        }
        match &self.way {
            Link::Gateway { server, url } => {
                *req.uri_mut() = format!("{url}{path}").parse()?;
                let (connection, headers) = server.connect(req.uri()).await?;
                for (name, value) in headers {
                    req.headers_mut().insert(name, value.parse()?);
                }
                let reply = connection.send(req).await?;
                if reply.status() == 401 {
                    server.renew().await;
                }
                Ok(reply)
            }
            Link::Ssh(tunnel) => {
                *req.uri_mut() = format!("http://127.0.0.1:8080{path}").parse()?;
                req.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {}", tunnel.key).parse()?);
                tunnel.connect().await?.send(req).await
            }
        }
    }

    pub async fn close(self: Arc<Self>) {
        if let Some(Link::Ssh(tunnel)) = Arc::into_inner(self).map(|p| p.way) {
            tunnel.close().await;
            match config::keep_minutes() {
                0 => eprintln!("The model unloads within 30 seconds."),
                minutes => eprintln!("The model stays loaded for {minutes} more minutes (`spr keep` changes that)."),
            }
        }
    }
}
