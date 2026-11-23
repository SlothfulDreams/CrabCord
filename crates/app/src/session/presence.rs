//! Your status and activity, and the Rich Presence games send through the
//! local RPC server.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crabcord_api::Client;
use crabcord_api::models::{Activity, ActivityType, PartialEmoji, Status};
use crabcord_gateway::Command;
use crabcord_store::Change;
use gpui_kit::*;

use super::{Session, SessionEvent, on_tokio, runtime};

impl Session {
    /// Sets the online status and custom status for every session.
    pub fn set_status(
        &mut self,
        status: Status,
        custom: Option<crabcord_api::proto::CustomStatus>,
        cx: &mut Context<Self>,
    ) {
        let status_name = match status {
            Status::Online => "online",
            Status::Idle => "idle",
            Status::Dnd => "dnd",
            Status::Invisible => "invisible",
            _ => "online",
        };
        let custom = custom.or_else(|| self.store.settings.custom_status.clone());
        self.store.settings.status = Some(status_name.to_owned());
        self.store.settings.custom_status.clone_from(&custom);

        self.push_presence(cx);

        let body = crabcord_api::proto::encode_status_update(status_name, custom.as_ref());
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// The status picked in settings; presence may report a different one
    /// (offline until a session connects, for instance).
    pub fn chosen_status(&self) -> Status {
        match self.store.settings.status.as_deref() {
            Some("idle") => Status::Idle,
            Some("dnd") => Status::Dnd,
            Some("invisible") => Status::Invisible,
            _ => Status::Online,
        }
    }

    /// Shows or hides the game you're playing on your profile.
    pub fn set_show_current_game(&mut self, show: bool, cx: &mut Context<Self>) {
        self.store.settings.show_current_game = Some(show);
        self.push_presence(cx);
        cx.notify();
        let body = crabcord_api::proto::encode_activity_update(show);
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// Sends the current status, custom status and game activity to the
    /// gateway and mirrors it locally.
    pub(super) fn push_presence(&mut self, cx: &mut Context<Self>) {
        let status = self.chosen_status();
        let mut activities: Vec<Activity> = self
            .store
            .settings
            .custom_status
            .as_ref()
            .filter(|c| !c.text.is_empty() || c.emoji_name.is_some())
            .map(|c| Activity {
                name: "Custom Status".to_owned(),
                kind: ActivityType::Custom,
                state: (!c.text.is_empty()).then(|| c.text.clone()),
                emoji: c.emoji_name.clone().map(|name| PartialEmoji {
                    id: c.emoji_id,
                    name: Some(name),
                    animated: false,
                }),
                ..Default::default()
            })
            .into_iter()
            .collect();
        let mut raw: Vec<serde_json::Value> = activities
            .iter()
            .filter_map(|a| serde_json::to_value(a).ok())
            .collect();
        // Unless you've chosen not to show what you're playing.
        let sharing = self.store.settings.show_current_game != Some(false);
        if let Some((_, game)) = self.game_activity.as_ref().filter(|_| sharing) {
            raw.push(game.clone());
            if let Ok(typed) = serde_json::from_value::<Activity>(game.clone()) {
                activities.push(typed);
            }
        }
        self.gateway.send(Command::UpdatePresence {
            status,
            activities: raw,
            afk: false,
        });
        let me = self.store.my_id();
        self.store.presences.insert(
            me,
            crabcord_api::models::Presence {
                user_id: Some(me),
                status,
                activities,
                ..Default::default()
            },
        );
        cx.emit(SessionEvent::Changed(Change::Presences));
        cx.notify();
    }

    /// Pushes a game's activity change, at most once per
    /// `GAME_PRESENCE_INTERVAL`. Games may update every second; the latest
    /// state is sent when the interval allows.
    fn push_game_presence(&mut self, cx: &mut Context<Self>) {
        if self.game_presence_flush.is_some() {
            return;
        }
        let wait = self
            .last_game_presence
            .map_or_default(|last| GAME_PRESENCE_INTERVAL.saturating_sub(last.elapsed()));
        if wait.is_zero() {
            self.last_game_presence = Some(Instant::now());
            self.push_presence(cx);
            return;
        }
        self.game_presence_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.game_presence_flush = None;
                this.last_game_presence = Some(Instant::now());
                this.push_presence(cx);
            })
            .ok();
        }));
    }

    /// Starts the local Rich Presence server once we know who we are.
    pub(super) fn start_rpc(&mut self, cx: &mut Context<Self>) {
        if self.rpc_events.is_some() {
            return;
        }
        let Some(me) = self.store.me.as_ref() else {
            return;
        };
        let user = serde_json::json!({
            "id": me.user.id,
            "username": me.user.username,
            "discriminator": me.user.discriminator,
            "global_name": me.user.global_name,
            "avatar": me.user.avatar,
            "bot": false,
        });
        let mut events = crabcord_rpc::spawn(runtime().handle(), user);
        self.rpc_events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.on_rpc_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn on_rpc_event(&mut self, event: crabcord_rpc::RpcEvent, cx: &mut Context<Self>) {
        self.activity_updates += 1;
        let update = self.activity_updates;
        match event {
            crabcord_rpc::RpcEvent::SetActivity {
                connection,
                application_id,
                activity: Some(activity),
            } => {
                let client = self.client.clone();
                let assets = self.assets.clone();
                cx.spawn(async move |this, cx| {
                    let activity = on_tokio(async move {
                        let mut activity =
                            crabcord_rpc::to_gateway_activity(&application_id, &activity);
                        resolve_assets(&client, &assets, &application_id, &mut activity).await;
                        activity
                    })
                    .await;
                    this.update(cx, |this, cx| {
                        if this.activity_updates != update {
                            return;
                        }
                        let unchanged = this
                            .game_activity
                            .as_ref()
                            .is_some_and(|(c, a)| *c == connection && *a == activity);
                        if !unchanged {
                            this.game_activity = Some((connection, activity));
                            this.push_game_presence(cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
            crabcord_rpc::RpcEvent::SetActivity {
                connection,
                activity: None,
                ..
            }
            | crabcord_rpc::RpcEvent::Disconnected { connection } => {
                if self
                    .game_activity
                    .as_ref()
                    .is_some_and(|(c, _)| *c == connection)
                {
                    self.game_activity = None;
                    self.push_game_presence(cx);
                }
            }
        }
    }
}

/// Minimum time between presence updates caused by games.
const GAME_PRESENCE_INTERVAL: Duration = Duration::from_secs(15);

/// Rich Presence image lookups, per application. Failed lookups are
/// cached too, so a game updating its activity doesn't repeat them.
#[derive(Default)]
pub(super) struct AssetCache {
    apps: HashMap<String, AppAssets>,
}

#[derive(Default)]
struct AppAssets {
    /// The application's uploaded art, once fetched.
    named: Option<Vec<crabcord_api::ApplicationAsset>>,
    /// Image URL → media proxy path (empty when the proxy rejected it).
    external: HashMap<String, String>,
}

impl AssetCache {
    fn app(&self, application: &str) -> Option<&AppAssets> {
        self.apps.get(application)
    }

    fn app_mut(&mut self, application: &str) -> &mut AppAssets {
        self.apps.entry(application.to_owned()).or_default()
    }

    fn has_url(&self, application: &str, url: &str) -> bool {
        self.app(application)
            .is_some_and(|app| app.external.contains_key(url))
    }

    fn has_named(&self, application: &str) -> bool {
        self.app(application).is_some_and(|app| app.named.is_some())
    }

    /// The gateway form of `value`: an asset ID for a named asset, or an
    /// `mp:` path for a proxied URL.
    fn resolve(&self, application: &str, value: &str) -> Option<String> {
        let app = self.app(application)?;
        if is_url(value) {
            return app.external.get(value).filter(|p| !p.is_empty()).cloned();
        }
        let named = app.named.as_deref()?;
        named.iter().find(|a| a.name == value).map(|a| a.id.clone())
    }
}

fn is_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

/// Rich Presence images arrive as asset names or URLs; the gateway wants
/// asset IDs or `mp:` media proxy paths.
async fn resolve_assets(
    client: &Client,
    cache: &Mutex<AssetCache>,
    application: &str,
    activity: &mut serde_json::Value,
) {
    let Some(assets) = activity.get_mut("assets").and_then(|a| a.as_object_mut()) else {
        return;
    };
    let keys = ["large_image", "small_image"];
    let values: Vec<(&str, String)> = keys
        .iter()
        .filter_map(|key| Some((*key, assets.get(*key)?.as_str()?.to_owned())))
        .collect();

    let uncached_urls: Vec<String> = {
        let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        values
            .iter()
            .map(|(_, v)| v)
            .filter(|v| is_url(v) && !cache.has_url(application, v))
            .cloned()
            .collect()
    };
    // A failed lookup isn't cached, so the art comes back on the next update.
    if !uncached_urls.is_empty()
        && let Some(proxied) = client
            .external_assets(application, &uncached_urls)
            .await
            .inspect_err(|err| tracing::debug!("couldn't proxy Rich Presence images: {err}"))
            .ok()
    {
        let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        let app = cache.app_mut(application);
        for url in uncached_urls {
            let path = proxied
                .iter()
                .find(|a| a.url == url)
                .map_or_default(|a| format!("mp:{}", a.external_asset_path));
            app.external.insert(url, path);
        }
    }

    let needs_named = values
        .iter()
        .any(|(_, v)| !is_url(v) && !v.starts_with("mp:"))
        && !cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_named(application);
    if needs_named
        && let Some(named) = client
            .application_assets(application)
            .await
            .inspect_err(|err| tracing::debug!("couldn't look up Rich Presence images: {err}"))
            .ok()
    {
        cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .app_mut(application)
            .named = Some(named);
    }

    let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    for (key, value) in values {
        if let Some(resolved) = cache.resolve(application, &value) {
            assets.insert(key.to_owned(), serde_json::Value::String(resolved));
        }
    }
}
