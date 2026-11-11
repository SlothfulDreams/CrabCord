//! Client-side tracking of Discord's per-route and global rate limits, so we
//! wait instead of hammering the API with requests that will be rejected.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use wreq::header::HeaderMap;

/// The longest wait we'll take Discord's word for.
pub(crate) const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Seconds Discord asked us to wait, as a duration. A header can hold
/// anything, and `Duration::from_secs_f64` panics on what isn't a length of
/// time: a negative or non-numeric value is no wait, and a huge one is capped.
pub(crate) fn wait(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).map_or(MAX_WAIT, |wait| wait.min(MAX_WAIT))
}

#[derive(Default)]
pub(crate) struct RateLimiter {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    global_reset: Option<Instant>,
    /// Route key → bucket hash reported by Discord.
    routes: HashMap<String, String>,
    /// Bucket hash (+ major parameter) → bucket state.
    buckets: HashMap<String, Bucket>,
}

struct Bucket {
    remaining: u32,
    reset: Instant,
}

impl RateLimiter {
    /// Waits until a request on `route` is not expected to be rate limited.
    pub(crate) async fn acquire(&self, route: &str) {
        loop {
            let wait = self.delay(route);
            match wait {
                Some(wait) => tokio::time::sleep(wait).await,
                None => return,
            }
        }
    }

    fn delay(&self, route: &str) -> Option<Duration> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(reset) = state.global_reset {
            if reset > now {
                return Some(reset - now);
            }
            state.global_reset = None;
        }
        let key = bucket_key(state.routes.get(route)?, route);
        let bucket = state.buckets.get_mut(&key)?;
        if bucket.reset <= now {
            state.buckets.remove(&key);
            return None;
        }
        if bucket.remaining == 0 {
            return Some(bucket.reset - now);
        }
        // Reserve a slot for this request; headers on the response correct it.
        bucket.remaining -= 1;
        None
    }

    pub(crate) fn update(&self, route: &str, headers: &HeaderMap) {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let Some(hash) = header("x-ratelimit-bucket") else {
            return;
        };
        let remaining = header("x-ratelimit-remaining").and_then(|v| v.parse().ok());
        let reset_after = header("x-ratelimit-reset-after").and_then(|v| v.parse::<f64>().ok());

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.routes.insert(route.to_owned(), hash.to_owned());
        if let (Some(remaining), Some(reset_after)) = (remaining, reset_after) {
            state.buckets.insert(
                bucket_key(hash, route),
                Bucket {
                    remaining,
                    reset: Instant::now() + wait(reset_after),
                },
            );
        }
    }

    pub(crate) fn set_global(&self, retry_after: Duration) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .global_reset = Some(Instant::now() + retry_after);
    }
}

/// Buckets are shared between routes but are still split by the major
/// parameter (channel, guild or webhook), which is the route's first ID.
fn bucket_key(hash: &str, route: &str) -> String {
    let major = route.split(':').nth(1).unwrap_or("");
    format!("{hash}:{major}")
}

/// Builds the route key for a request: the method, the major parameter and
/// the path with every other ID replaced, so `/channels/1/messages/2` and
/// `/channels/1/messages/3` share a key but `/channels/4/...` does not.
pub(crate) fn route_key(method: &wreq::Method, path: &str) -> String {
    let path = path.split('?').next().unwrap_or(path);
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let mut major = "";
    let mut normalized = Vec::with_capacity(segments.len());
    let mut previous = "";
    for (index, segment) in segments.iter().enumerate() {
        let is_id = !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit());
        if is_id && index == 1 && matches!(previous, "channels" | "guilds" | "webhooks") {
            major = segment;
            normalized.push(":major");
        } else if is_id {
            normalized.push(":id");
        } else if previous == "reactions" {
            // Every emoji shares the reaction bucket.
            normalized.push(":emoji");
        } else {
            normalized.push(segment);
        }
        previous = segment;
    }
    // Deleting old messages has its own, much stricter bucket.
    let suffix = if *method == wreq::Method::DELETE && path.contains("/messages/") {
        ":delete"
    } else {
        ""
    };
    format!("{method}:{major}:/{}{suffix}", normalized.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wreq::Method;

    #[test]
    fn route_keys() {
        assert_eq!(
            route_key(&Method::GET, "/channels/123/messages?limit=50"),
            "GET:123:/channels/:major/messages"
        );
        assert_eq!(
            route_key(
                &Method::PUT,
                "/channels/1/messages/2/reactions/%F0%9F%91%8D/@me"
            ),
            "PUT:1:/channels/:major/messages/:id/reactions/:emoji/@me"
        );
        assert_eq!(route_key(&Method::GET, "/users/@me"), "GET::/users/@me");
        assert_eq!(
            route_key(&Method::DELETE, "/channels/1/messages/2"),
            "DELETE:1:/channels/:major/messages/:id:delete"
        );
    }

    #[tokio::test]
    async fn waits_for_exhausted_bucket() {
        let limiter = RateLimiter::default();
        let route = "GET:1:/channels/:major/messages";
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-bucket", "abc".parse().unwrap());
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        headers.insert("x-ratelimit-reset-after", "0.05".parse().unwrap());
        limiter.update(route, &headers);
        assert!(limiter.delay(route).is_some());
        let start = Instant::now();
        limiter.acquire(route).await;
        assert!(start.elapsed() >= Duration::from_millis(40));
        // Other channels are unaffected.
        assert!(limiter.delay("GET:2:/channels/:major/messages").is_none());
    }

    #[test]
    fn a_nonsense_reset_header_is_no_wait() {
        let limiter = RateLimiter::default();
        let route = "GET:1:/channels/:major/messages";
        for reset_after in ["nan", "-1"] {
            let mut headers = HeaderMap::new();
            headers.insert("x-ratelimit-bucket", "abc".parse().unwrap());
            headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
            headers.insert("x-ratelimit-reset-after", reset_after.parse().unwrap());
            limiter.update(route, &headers);
            assert_eq!(limiter.delay(route), None, "reset-after: {reset_after}");
        }
    }

    #[test]
    fn an_endless_reset_header_is_capped() {
        let limiter = RateLimiter::default();
        let route = "GET:1:/channels/:major/messages";
        for reset_after in ["inf", "1e300"] {
            let mut headers = HeaderMap::new();
            headers.insert("x-ratelimit-bucket", "abc".parse().unwrap());
            headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
            headers.insert("x-ratelimit-reset-after", reset_after.parse().unwrap());
            limiter.update(route, &headers);
            let wait = limiter.delay(route).expect("the bucket is exhausted");
            assert!(wait <= MAX_WAIT, "reset-after: {reset_after}");
        }
    }
}
