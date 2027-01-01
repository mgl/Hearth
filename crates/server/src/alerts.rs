//! What the operator has to know at once, sent where they asked: a phone, or
//! a channel of a messenger. Never who did what: only how the relay does.

use crate::Shared;
use crate::config::{AlertFormat, Alerts};
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;

/// When it is tried again: the network may be what fails.
const AGAIN: [Duration; 3] = [
    Duration::from_secs(10),
    Duration::from_secs(60),
    Duration::from_secs(600),
];

/// Send `text` to the operator, if they want to hear of it.
pub(crate) fn tell(shared: &Arc<Shared>, text: impl Into<String>) {
    let text = text.into();
    let (to, text) = {
        let config = shared.config.read();
        (config.alerts.clone(), signed(&config.name, &text))
    };
    if to.url.is_empty() {
        return;
    }
    let closing = shared.closing.clone();
    tokio::spawn(async move {
        let mut again = AGAIN.iter();
        while let Err(e) = send(&to, &text).await {
            let Some(wait) = again.next() else {
                return tracing::error!("an alert was not sent: {e:#}");
            };
            tokio::select! {
                () = tokio::time::sleep(*wait) => {}
                () = closing.cancelled() => return,
            }
        }
    });
}

/// An operator may have several relays.
pub fn signed(name: &str, text: &str) -> String {
    match name {
        "" => format!("Hearth relay: {text}"),
        name => format!("{name}: {text}"),
    }
}

/// Send `text` once.
pub async fn send(to: &Alerts, text: &str) -> Result<()> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()?;
    let request = http.post(&to.url);
    let json = |key: &str| {
        let body = serde_json::json!({ key: text }).to_string();
        let kind = reqwest::header::CONTENT_TYPE;
        http.post(&to.url)
            .header(kind, "application/json")
            .body(body)
    };
    let request = match to.format {
        AlertFormat::Text => request.body(text.to_owned()),
        AlertFormat::Slack => json("text"),
        AlertFormat::Discord => json("content"),
    };
    // whoever has the address can write there: it stays out of the log
    let answer = request.send().await.map_err(reqwest::Error::without_url)?;
    answer
        .error_for_status()
        .map_err(reqwest::Error::without_url)?;
    Ok(())
}
