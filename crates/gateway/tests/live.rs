//! Talks to the real Discord gateway. Run with `cargo test -- --ignored`.

use std::time::Duration;

use crabcord_api::ClientProperties;
use crabcord_gateway::{Gateway, GatewayEvent};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs network access"]
async fn rejects_invalid_token() {
    let runtime = tokio::runtime::Handle::current();
    let (gateway, mut events) =
        Gateway::spawn(&runtime, "invalid".into(), ClientProperties::new(1));
    // Getting a 4004 proves the socket, zstd stream and handshake all work.
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = events.recv().await {
            if let GatewayEvent::AuthFailed = event {
                return true;
            }
        }
        false
    })
    .await;
    gateway.shutdown();
    assert_eq!(result, Ok(true));
}
