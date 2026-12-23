//! The desktop portal: it follows the settings of the desktop, its script
//! included.

use super::Found;

pub async fn find(url: String) -> anyhow::Result<Found> {
    let bus = zbus::Connection::session().await?;
    let answer = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.ProxyResolver"),
            "Lookup",
            &(url,),
        )
        .await?;
    Ok(Found {
        proxies: answer.body().deserialize()?,
        // nothing asks for the user's session here, so it does not matter
        discovered: false,
    })
}
