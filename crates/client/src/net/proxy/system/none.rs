//! Systems whose proxies we do not look up: phones, for now. A relay behind
//! such a proxy is not reached from them.

use super::Found;

pub async fn find(_url: String) -> anyhow::Result<Found> {
    Ok(Found::default())
}
