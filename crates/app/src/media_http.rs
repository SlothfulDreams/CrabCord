//! GPUI's HTTP client (used to load images) backed by the same Chrome
//! fingerprint as the rest of CrabCord's traffic.

use std::io::Read as _;

use futures::{AsyncReadExt as _, FutureExt as _};
use gpui_kit::http_client::{AsyncBody, HttpClient, Inner, RedirectPolicy, Url, http};
use http::HeaderValue;

pub struct MediaHttpClient {
    client: wreq::Client,
    user_agent: HeaderValue,
}

impl MediaHttpClient {
    pub fn new() -> Self {
        std::thread::spawn(crate::media_cache::trim);
        Self {
            client: crabcord_api::http::media_client(),
            user_agent: HeaderValue::from_str(&crabcord_api::properties::user_agent())
                .expect("user agent is a valid header"),
        }
    }
}

impl HttpClient for MediaHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        request: http::Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<http::Response<AsyncBody>>> {
        let (parts, body) = request.into_parts();
        let uri = parts.uri.to_string();
        let cache_path = (parts.method == http::Method::GET)
            .then(|| Url::parse(&uri).ok())
            .flatten()
            .and_then(|url| crate::media_cache::path_for(&url));
        let mut builder = self
            .client
            .request(parts.method, uri)
            .headers(parts.headers);
        if let Some(policy) = parts.extensions.get::<RedirectPolicy>() {
            builder = builder.redirect(match policy {
                RedirectPolicy::NoFollow => wreq::redirect::Policy::none(),
                RedirectPolicy::FollowLimit(limit) => {
                    wreq::redirect::Policy::limited(*limit as usize)
                }
                RedirectPolicy::FollowAll => wreq::redirect::Policy::limited(100),
            });
        }
        async move {
            let body = match body.0 {
                Inner::Empty => Vec::new(),
                Inner::Bytes(mut cursor) => {
                    let mut bytes = Vec::new();
                    cursor.read_to_end(&mut bytes)?;
                    bytes
                }
                Inner::AsyncReader(mut reader) => {
                    let mut bytes = Vec::new();
                    reader.read_to_end(&mut bytes).await?;
                    bytes
                }
            };
            if !body.is_empty() {
                builder = builder.body(body);
            }
            crate::session::on_tokio(async move {
                if let Some(path) = cache_path.clone() {
                    let cached =
                        tokio::task::spawn_blocking(move || crate::media_cache::read(&path))
                            .await
                            .ok()
                            .flatten();
                    if let Some(bytes) = cached {
                        return Ok(http::Response::builder()
                            .status(200)
                            .body(AsyncBody::from_bytes(bytes.into()))?);
                    }
                }
                let response = builder.send().await?;
                let status = response.status();
                let mut converted = http::Response::builder()
                    .status(status.as_u16())
                    .version(response.version());
                *converted.headers_mut().expect("fresh builder") = response.headers().clone();
                let bytes = response.bytes().await?;
                if let Some(path) = cache_path.filter(|_| status == wreq::StatusCode::OK) {
                    let body = bytes.clone();
                    tokio::task::spawn_blocking(move || crate::media_cache::write(&path, &body));
                }
                Ok(converted.body(AsyncBody::from_bytes(bytes))?)
            })
            .await
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs network access"]
    fn loads_cdn_image() {
        let client = MediaHttpClient::new();
        let response = futures::executor::block_on(client.get(
            "https://cdn.discordapp.com/embed/avatars/0.png",
            AsyncBody::empty(),
            true,
        ))
        .unwrap();
        assert_eq!(response.status(), 200);
        let mut body = Vec::new();
        futures::executor::block_on(response.into_body().read_to_end(&mut body)).unwrap();
        assert!(body.starts_with(b"\x89PNG"));
    }
}
