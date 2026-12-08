use reqwest::Client;
use serde::de::DeserializeOwned;

use crate::error::AppResult;

pub fn build_client() -> Client {
    noctane_music_core::catalog::http::build_client(concat!(
        "Noctane/",
        env!("CARGO_PKG_VERSION"),
        " (desktop music player)"
    ))
}

/// GETs JSON. Network failures, non-2xx statuses and errors delivered inside a 200
/// response all become descriptive errors. A server error or dropped connection is
/// retried once, since public APIs have occasional blips.
pub async fn get_json<T: DeserializeOwned>(
    client: &Client,
    url: &str,
    query: &[(&str, String)],
) -> AppResult<T> {
    noctane_music_core::catalog::http::get_json(client, url, query)
        .await
        .map_err(Into::into)
}
