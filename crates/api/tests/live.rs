//! Talks to the real Discord API. Run with `cargo test -- --ignored`.

use crabcord_api::{Client, Error, properties};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs network access"]
async fn scrapes_build_number_and_rejects_bad_token() {
    let build = properties::fetch_build_number(&reqwest::Client::new()).await;
    assert!(
        build.is_some_and(|b| b > 100_000),
        "build number: {build:?}"
    );

    let client = Client::connect("invalid".into()).await;
    assert!(matches!(
        client.current_user().await,
        Err(Error::Unauthorized)
    ));
}
