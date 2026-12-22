//! Telling the control server that this PC is on and what it has free. The answer
//! brings the list of revoked users and the right time.

use crate::{REPORT_EVERY, gateway::Gateway, log::log};
use anyhow::Result;
use fleet_common::{
    api::{ErrorReply, REPORT_SIGNATURE, Report, ReportReply, Status},
    http::{self, Client, hyper},
    sign::Use,
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Notify, time::timeout};

pub async fn report_for_ever(gateway: Arc<Gateway>, server: Client) {
    let mut trouble = String::new();
    let news = Arc::new(Notify::new());
    for mut state in gateway.engines.all().iter().map(|e| e.changes()) {
        let news = news.clone();
        tokio::spawn(async move {
            while state.changed().await.is_ok() {
                news.notify_one();
            }
        });
    }
    loop {
        let result = timeout(Duration::from_secs(15), report(&gateway, &server)).await;
        let now = match result {
            Ok(Ok(())) => String::new(),
            Ok(Err(e)) => format!("{e:#}"),
            Err(_) => "no answer".into(),
        };
        if now != trouble && !now.is_empty() {
            log(&format!("report: {now}")); // once, not every ten seconds
        }
        trouble = now;
        // That a model is being loaded or unloaded is told at once.
        tokio::select! {
            () = tokio::time::sleep(REPORT_EVERY) => {}
            () = news.notified() => {}
        }
    }
}

async fn report(gateway: &Gateway, server: &Client) -> Result<()> {
    if !gateway.eyes.reachable() {
        return Ok(()); // so that the server sees it as off, and can wake it
    }
    let engine = &gateway.config.engine;
    let look = gateway.loads.look(gateway).await;
    let busy_owner = gateway.live().busy.is_some();
    let status = Status {
        engine: gateway.engines.state().name().into(),
        models: gateway.engines.models.iter().map(|m| gateway.loads.known(m)).collect(),
        context: engine.context,
        busy_owner,
        person: gateway.config.owner.show_presence && gateway.eyes.person().await,
        gpus: look.gpus,
        machine: look.machine,
        loaded: look.loaded,
        together: engine.max_loaded_models,
        limits: gateway.config.limits,
        keep_seconds: match gateway.engines.state() {
            crate::engine::State::Ready => gateway.live().keep_seconds(gateway.config.idle_stop_minutes),
            _ => 0,
        },
    };
    let body = serde_json::to_vec(&Report { node: gateway.bundle.node.clone(), status })?;
    let url: hyper::Uri = format!("{}/v1/report", gateway.bundle.server).parse()?;
    let connection = server.connect(&url).await?;
    let signed = [&connection.binding[..], &body].concat(); // good for this connection only
    let req = hyper::Request::post(url)
        .header(REPORT_SIGNATURE, gateway.bundle.report_key.sign(Use::Report, &signed))
        .body(http::full(body))?;
    let reply = connection.send(req).await?;
    let status = reply.status();
    let body = http::read(reply.into_body(), 4 << 20).await?;
    if status != 200 {
        let error: ErrorReply = serde_json::from_slice(&body).unwrap_or_default();
        anyhow::bail!("{status} {}", error.error);
    }
    let reply: ReportReply = serde_json::from_slice(&body)?;
    gateway.set_server_time(reply.now);
    gateway.live().revoked = reply.revoked;
    Ok(())
}
