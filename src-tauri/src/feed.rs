//! Pulling aggregator orders from a JSON feed over HTTPS.
//!
//! The feed answers a GET with either a list of orders or `{ "orders": [...] }`.
//! See docs/aggregator-feed.md.

use crate::db::AggregatorLineInput;
use serde::Deserialize;
use std::time::Duration;

const MAX_FEED_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ORDERS: usize = 500;
const KEY_SERVICE: &str = "Restaurent POS aggregator";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FeedOrder {
    pub external_order_id: String,
    #[serde(default)]
    pub food_value_paise: Option<i64>,
    pub lines: Vec<AggregatorLineInput>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FeedBody {
    Wrapped { orders: Vec<FeedOrder> },
    Bare(Vec<FeedOrder>),
}

pub fn parse_feed(value: serde_json::Value) -> Result<Vec<FeedOrder>, String> {
    let orders = match serde_json::from_value::<FeedBody>(value) {
        Ok(FeedBody::Wrapped { orders }) | Ok(FeedBody::Bare(orders)) => orders,
        Err(_) => return Err("the order feed is not in the expected format".into()),
    };
    if orders.len() > MAX_ORDERS {
        return Err(format!("the order feed sent more than {MAX_ORDERS} orders"));
    }
    Ok(orders)
}

/// HTTPS only, except for a bridge running on this same computer.
pub fn check_feed_url(url: &str) -> Result<(), String> {
    let bad = || "enter an https:// address for the order feed".to_string();
    if url.len() > 2000 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(bad());
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.contains('@') {
        return Err(bad());
    }
    if !secure {
        let name = host.split(':').next().unwrap_or("");
        if name != "127.0.0.1" && name != "localhost" {
            return Err(bad());
        }
    }
    Ok(())
}

pub fn fetch_feed(url: &str, api_key: Option<&str>) -> Result<Vec<FeedOrder>, String> {
    check_feed_url(url)?;
    let agent = ureq::config::Config::builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(15)))
        .max_redirects(0)
        .build()
        .new_agent();
    let mut request = agent.get(url).header("Accept", "application/json");
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let mut response = request.call().map_err(|err| match err {
        ureq::Error::StatusCode(401 | 403) => "the order feed refused the API key".to_string(),
        ureq::Error::StatusCode(code) => format!("the order feed answered with error {code}"),
        other => format!("cannot reach the order feed: {other}"),
    })?;
    if !response.status().is_success() {
        return Err(format!("the order feed answered with status {}", response.status().as_u16()));
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_FEED_BYTES)
        .read_to_string()
        .map_err(|err| format!("cannot read the order feed: {err}"))?;
    let value = serde_json::from_str(&body)
        .map_err(|_| "the order feed did not send JSON".to_string())?;
    parse_feed(value)
}

pub fn load_api_key(channel: &str) -> Option<String> {
    keyring::Entry::new(KEY_SERVICE, channel).ok()?.get_password().ok()
}

/// Saves the API key in Windows Credential Manager. An empty key removes it.
pub fn save_api_key(channel: &str, key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.len() > 1000 || key.chars().any(|c| c.is_control()) {
        return Err("that API key is not valid".into());
    }
    let entry = keyring::Entry::new(KEY_SERVICE, channel)
        .map_err(|e| format!("cannot save the API key: {e}"))?;
    if key.is_empty() {
        let _ = entry.delete_credential();
        return Ok(());
    }
    entry.set_password(key).map_err(|e| format!("cannot save the API key: {e}"))
}
