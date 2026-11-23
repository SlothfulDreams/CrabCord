//! Activities run in CrabCord: joining one, its window, and answering the
//! Embedded App SDK's commands for it.

use std::collections::HashSet;
use std::sync::Arc;

use crabcord_api::Snowflake;
use crabcord_api::models::{ActivityShelf, EmbeddedActivity, User};
use crabcord_login::activity::ActivityWindow;
use crabcord_rpc::embedded::{self, Incoming};
use futures::StreamExt as _;
use gpui_kit::*;
use serde_json::{Value, json};

use super::{Session, SessionEvent, on_tokio};

/// The activity you're in, and its window.
pub struct RunningActivity {
    window: ActivityWindow,
    application: Snowflake,
    name: String,
    channel: Snowflake,
    location_id: String,
    instance_id: String,
    /// Events the page asked to hear about.
    subscriptions: HashSet<String>,
    _relay: Task<()>,
}

impl RunningActivity {
    fn send(&mut self, message: &Value) {
        if let Err(err) = self.window.send(&message.to_string()) {
            tracing::debug!("activity window gone: {err}");
        }
    }
}

/// The activity page's address, with what the SDK reads from it.
fn activity_url(activity: &EmbeddedActivity) -> String {
    let location = &activity.location;
    let mut url = format!(
        "https://{}.discordsays.com/?instance_id={}&location_id={}&launch_id={}&frame_id={}&platform=desktop&channel_id={}",
        activity.application_id,
        activity.composite_instance_id,
        location.id,
        activity.launch_id,
        Snowflake::nonce(),
        location.channel_id,
    );
    if let Some(guild) = location.guild_id {
        url.push_str(&format!("&guild_id={guild}"));
    }
    url
}

fn user_json(user: &User) -> Value {
    embedded::user(
        &user.id.to_string(),
        &user.username,
        user.global_name.as_deref(),
        user.avatar.as_deref(),
        user.bot,
    )
}

impl Session {
    /// Joins `activity` (it must be in the call you're in) and opens it.
    pub fn join_activity(&mut self, activity: EmbeddedActivity, cx: &mut Context<Self>) {
        let Some(session_id) = self
            .voice
            .as_ref()
            .and_then(|call| call.session_id())
            .map(str::to_owned)
        else {
            cx.emit(SessionEvent::Error(
                "Join the voice channel to join its activity".into(),
            ));
            return;
        };
        let client = self.client.clone();
        let (channel, guild, application) = (
            activity.location.channel_id,
            activity.location.guild_id,
            activity.application_id,
        );
        cx.spawn(async move |this, cx| {
            let launched = on_tokio(async move {
                client
                    .launch_activity(channel, application, &session_id, guild)
                    .await
            })
            .await;
            this.update(cx, |this, cx| match launched {
                Ok(()) => this.open_activity(&activity, cx),
                Err(err) => cx.emit(SessionEvent::Error(
                    format!("Couldn't join the activity: {err}").into(),
                )),
            })
            .ok();
        })
        .detach();
    }

    /// The activities that can be started in the call you're in, best
    /// first; empty while they load, which this starts.
    pub fn activity_shelf(&mut self, cx: &mut Context<Self>) -> Arc<ActivityShelf> {
        let guild = self.voice.as_ref().and_then(|call| call.guild_id);
        if let Some(shelf) = self.activity_shelves.get(&guild) {
            return shelf.clone();
        }
        self.activity_shelves.insert(guild, Arc::default());
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let shelf = on_tokio(async move { client.activity_shelf(guild).await }).await;
            this.update(cx, |this, cx| match shelf {
                Ok(shelf) => {
                    this.activity_shelves.insert(guild, Arc::new(shelf));
                    cx.notify();
                }
                Err(err) => {
                    // Asked for again next time.
                    this.activity_shelves.remove(&guild);
                    tracing::warn!("couldn't load the activities: {err}");
                }
            })
            .ok();
        })
        .detach();
        Arc::default()
    }

    /// Starts `application`'s activity in the call you're in, or joins it
    /// if it's running already. It opens once Discord says it's running.
    pub fn start_activity(&mut self, application: Snowflake, name: String, cx: &mut Context<Self>) {
        let Some((channel, guild, session_id)) = self.voice.as_ref().and_then(|call| {
            Some((
                call.channel_id,
                call.guild_id,
                call.session_id()?.to_owned(),
            ))
        }) else {
            return;
        };
        self.store.app_names.insert(application, name);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let launched = on_tokio(async move {
                client
                    .launch_activity(channel, application, &session_id, guild)
                    .await
            })
            .await;
            this.update(cx, |this, cx| match launched {
                Ok(()) => {
                    this.starting_activity = Some((channel, application));
                    this.open_started_activity(cx);
                }
                Err(err) => cx.emit(SessionEvent::Error(
                    format!("Couldn't start the activity: {err}").into(),
                )),
            })
            .ok();
        })
        .detach();
    }

    /// Opens the activity you started, once you're in it.
    pub(super) fn open_started_activity(&mut self, cx: &mut Context<Self>) {
        let Some((channel, application)) = self.starting_activity else {
            return;
        };
        let me = self.store.my_id();
        let running = self.store.activities.get(&channel).and_then(|running| {
            running.iter().find(|activity| {
                activity.application_id == application
                    && activity.participants.iter().any(|p| p.user_id == me)
            })
        });
        if let Some(activity) = running.cloned() {
            self.starting_activity = None;
            self.open_activity(&activity, cx);
        }
    }

    fn open_activity(&mut self, activity: &EmbeddedActivity, cx: &mut Context<Self>) {
        let name = self
            .store
            .app_names
            .get(&activity.application_id)
            .cloned()
            .unwrap_or_else(|| "Activity".to_owned());
        let opened = ActivityWindow::open(&activity_url(activity), &format!("{name} — CrabCord"));
        let (window, lines) = match opened {
            Ok(opened) => opened,
            Err(err) => {
                cx.emit(SessionEvent::Error(
                    format!("Couldn't open the activity: {err}").into(),
                ));
                return;
            }
        };
        // The window's messages arrive on a plain thread; hand them over.
        let (forward, mut messages) = futures::channel::mpsc::unbounded();
        std::thread::spawn(move || {
            for line in lines {
                if forward.unbounded_send(line).is_err() {
                    break;
                }
            }
        });
        let relay = cx.spawn(async move |this, cx| {
            while let Some(line) = messages.next().await {
                let open = this
                    .update(cx, |this, cx| this.on_activity_message(&line, cx))
                    .is_ok();
                if !open {
                    return;
                }
            }
            // The window closed.
            this.update(cx, |this, cx| this.leave_activity(cx)).ok();
        });
        self.activity = Some(RunningActivity {
            window,
            application: activity.application_id,
            name,
            channel: activity.location.channel_id,
            location_id: activity.location.id.clone(),
            instance_id: activity.instance_id.clone(),
            subscriptions: HashSet::new(),
            _relay: relay,
        });
    }

    /// Closes the activity's window and tells Discord you left.
    pub fn leave_activity(&mut self, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.take() else {
            return;
        };
        let session_id = self
            .voice
            .as_ref()
            .and_then(|call| call.session_id())
            .map_or_default(str::to_owned);
        self.fire(cx, move |client| async move {
            client
                .leave_activity(
                    activity.application,
                    &activity.location_id,
                    &activity.instance_id,
                    &session_id,
                )
                .await
        });
    }

    fn reply_to_activity(&mut self, message: &Value) {
        if let Some(activity) = self.activity.as_mut() {
            activity.send(message);
        }
    }

    /// Handles a message from the activity's page.
    fn on_activity_message(&mut self, line: &str, cx: &mut Context<Self>) {
        let Some(message) = serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|m| Incoming::parse(&m))
        else {
            return;
        };
        match message {
            Incoming::Handshake { .. } => {
                let me = self.store.me.as_ref().map(|me| user_json(&me.user));
                self.reply_to_activity(&embedded::ready(me.unwrap_or(Value::Null)));
            }
            Incoming::Close => self.leave_activity(cx),
            Incoming::Command {
                cmd,
                args,
                evt,
                nonce,
            } => self.on_activity_command(&cmd, args, evt, &nonce, cx),
        }
    }

    fn on_activity_command(
        &mut self,
        cmd: &str,
        args: Value,
        evt: Option<String>,
        nonce: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(activity) = self.activity.as_ref() else {
            return;
        };
        let (application, channel, name) = (
            activity.application,
            activity.channel,
            activity.name.clone(),
        );
        let data = match cmd {
            "SUBSCRIBE" | "UNSUBSCRIBE" => {
                let Some(evt) = evt else {
                    let error = embedded::error(cmd, nonce, embedded::INVALID_EVENT, "No event");
                    self.reply_to_activity(&error);
                    return;
                };
                if let Some(activity) = self.activity.as_mut() {
                    if cmd == "SUBSCRIBE" {
                        activity.subscriptions.insert(evt.clone());
                    } else {
                        activity.subscriptions.remove(&evt);
                    }
                }
                json!({ "evt": evt })
            }
            "AUTHORIZE" => {
                // Asked in the window; the answer comes back through
                // `answer_activity_authorize`.
                cx.emit(SessionEvent::AuthorizeActivity {
                    app: name,
                    scopes: embedded::scopes(&args),
                    nonce: nonce.to_owned(),
                    args,
                });
                return;
            }
            "AUTHENTICATE" => {
                self.authenticate_activity(args, nonce, cx);
                return;
            }
            "GET_ACTIVITY_INSTANCE_CONNECTED_PARTICIPANTS" => {
                json!({ "participants": self.activity_participants() })
            }
            "GET_CHANNEL" => {
                let wanted = args["channel_id"]
                    .as_str()
                    .and_then(|id| id.parse().ok())
                    .map(Snowflake);
                if wanted.is_some_and(|w| w != channel) {
                    let error = embedded::error(
                        cmd,
                        nonce,
                        embedded::INVALID_CHANNEL,
                        "Only the activity's own channel can be read",
                    );
                    self.reply_to_activity(&error);
                    return;
                }
                self.channel_json(channel)
            }
            "GET_CHANNEL_PERMISSIONS" => {
                json!({ "permissions": self.store.permissions_in(channel).bits().to_string() })
            }
            "GET_PLATFORM_BEHAVIORS" => json!({ "iosKeyboardResizesView": false }),
            "USER_SETTINGS_GET_LOCALE" => json!({ "locale": "en-US" }),
            "ENCOURAGE_HW_ACCELERATION" => json!({ "enabled": true }),
            "SET_CONFIG" => json!({ "use_interactive_pip": false }),
            // Acknowledged; analytics aren't passed on.
            "SET_ORIENTATION_LOCK_STATE" | "CAPTURE_LOG" | "SEND_ANALYTICS_EVENT" => Value::Null,
            // Shown back as set; CrabCord doesn't change your status for it.
            "SET_ACTIVITY" => {
                let mut shown = args["activity"].clone();
                if let Some(fields) = shown.as_object_mut() {
                    fields.entry("name").or_insert(json!(name));
                    fields.entry("type").or_insert(json!(0));
                    fields.insert("application_id".into(), json!(application.to_string()));
                }
                shown
            }
            "OPEN_EXTERNAL_LINK" => {
                if let Some(url) = args["url"].as_str() {
                    cx.emit(SessionEvent::OpenActivityLink(url.to_owned().into()));
                }
                json!({ "opened": null })
            }
            "GET_SKUS_EMBEDDED" => json!({ "skus": [] }),
            "GET_ENTITLEMENTS_EMBEDDED" => json!({ "entitlements": [] }),
            _ => {
                let error = embedded::error(
                    cmd,
                    nonce,
                    embedded::INVALID_COMMAND,
                    "CrabCord doesn't support this yet",
                );
                self.reply_to_activity(&error);
                return;
            }
        };
        self.reply_to_activity(&embedded::reply(cmd, nonce, data));
    }

    /// You chose whether to let the activity access your account.
    pub fn answer_activity_authorize(
        &mut self,
        nonce: String,
        args: Value,
        approved: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(activity) = self.activity.as_ref() else {
            return;
        };
        if !approved {
            let error = embedded::error(
                "AUTHORIZE",
                &nonce,
                embedded::OAUTH2_ERROR,
                "Not authorized",
            );
            self.reply_to_activity(&error);
            return;
        }
        let application = activity.application;
        let channel = activity.channel;
        let found = self.store.channels.get(&channel);
        let location = json!({
            "guild_id": found
                .and_then(|c| c.guild_id)
                .map_or_else(|| "10000".to_owned(), |g| g.to_string()),
            "channel_id": channel.to_string(),
            "channel_type": found.map_or(10000, |c| u32::from(u8::from(c.kind))),
        });
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let scopes = embedded::scopes(&args);
            let authorized = on_tokio(async move {
                client
                    .oauth2_authorize(application, &args, &scopes, location)
                    .await
            })
            .await;
            this.update(cx, |this, _| {
                let message = match authorized
                    .inspect_err(|err| tracing::debug!("activity authorization failed: {err}"))
                    .ok()
                    .and_then(|location| embedded::code_from_location(&location))
                {
                    Some(code) => embedded::reply("AUTHORIZE", &nonce, json!({ "code": code })),
                    None => embedded::error(
                        "AUTHORIZE",
                        &nonce,
                        embedded::OAUTH2_ERROR,
                        "Authorization failed",
                    ),
                };
                this.reply_to_activity(&message);
            })
            .ok();
        })
        .detach();
    }

    /// Checks the access token the activity got and tells it whose it is.
    fn authenticate_activity(&mut self, args: Value, nonce: &str, cx: &mut Context<Self>) {
        let token = args["access_token"].as_str().unwrap_or_default().to_owned();
        let client = self.client.clone();
        let nonce = nonce.to_owned();
        cx.spawn(async move |this, cx| {
            let checked = {
                let token = token.clone();
                on_tokio(async move { client.oauth2_me(&token).await }).await
            };
            this.update(cx, |this, _| {
                let message = match checked {
                    Ok(me) => {
                        let mut user = me["user"].clone();
                        if let Some(fields) = user.as_object_mut() {
                            fields.entry("public_flags").or_insert(json!(0));
                            fields.entry("discriminator").or_insert(json!("0"));
                        }
                        let mut application = me["application"].clone();
                        if let Some(fields) = application.as_object_mut() {
                            fields.entry("description").or_insert(json!(""));
                        }
                        embedded::reply(
                            "AUTHENTICATE",
                            &nonce,
                            json!({
                                "access_token": token,
                                "user": user,
                                "scopes": me["scopes"],
                                "expires": me["expires"],
                                "application": application,
                            }),
                        )
                    }
                    Err(err) => {
                        tracing::debug!("activity token check failed: {err}");
                        embedded::error(
                            "AUTHENTICATE",
                            &nonce,
                            embedded::INVALID_TOKEN,
                            "Invalid access token",
                        )
                    }
                };
                this.reply_to_activity(&message);
            })
            .ok();
        })
        .detach();
    }

    /// The users in the activity, as the SDK describes them.
    fn activity_participants(&self) -> Vec<Value> {
        let Some(activity) = self.activity.as_ref() else {
            return Vec::new();
        };
        self.store
            .activities
            .get(&activity.channel)
            .and_then(|list| {
                list.iter()
                    .find(|a| a.application_id == activity.application)
            })
            .map_or_default(|running| {
                running
                    .participants
                    .iter()
                    .filter_map(|p| self.store.user(p.user_id))
                    .map(user_json)
                    .collect()
            })
    }

    fn channel_json(&self, channel: Snowflake) -> Value {
        let found = self.store.channels.get(&channel);
        let guild = found.and_then(|c| c.guild_id);
        let voice_states: Vec<Value> = self
            .store
            .voice_members(channel)
            .into_iter()
            .filter_map(|state| {
                let user = self.store.user(state.user_id)?;
                Some(json!({
                    "mute": false,
                    "nick": self.store.display_name(guild, state.user_id),
                    "user": user_json(user),
                    "voice_state": {
                        "mute": state.mute,
                        "deaf": state.deaf,
                        "self_mute": state.self_mute,
                        "self_deaf": state.self_deaf,
                        "suppress": state.suppress,
                    },
                    "volume": 100,
                }))
            })
            .collect();
        json!({
            "id": channel.to_string(),
            "type": found.map_or(2, |c| u8::from(c.kind)),
            "guild_id": guild.map(|g| g.to_string()),
            "name": found.and_then(|c| c.name.clone()),
            "voice_states": voice_states,
            "messages": [],
        })
    }

    /// Someone in the call started or stopped talking.
    pub(super) fn activity_speaking(&mut self, user: Snowflake, speaking: bool) {
        let Some(activity) = self.activity.as_mut() else {
            return;
        };
        let evt = if speaking {
            "SPEAKING_START"
        } else {
            "SPEAKING_STOP"
        };
        if activity.subscriptions.contains(evt) {
            let data = json!({
                "channel_id": activity.channel.to_string(),
                "user_id": user.to_string(),
            });
            activity.send(&embedded::dispatch(evt, data));
        }
    }

    /// The activity's participants may have changed.
    pub(super) fn activity_participants_changed(&mut self) {
        let wanted = self.activity.as_ref().is_some_and(|a| {
            a.subscriptions
                .contains("ACTIVITY_INSTANCE_PARTICIPANTS_UPDATE")
        });
        if wanted {
            let data = json!({ "participants": self.activity_participants() });
            let message = embedded::dispatch("ACTIVITY_INSTANCE_PARTICIPANTS_UPDATE", data);
            self.reply_to_activity(&message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::activity_url;
    use crabcord_api::Snowflake;
    use crabcord_api::models::{ActivityLocation, EmbeddedActivity};

    #[test]
    fn the_page_is_told_its_instance_and_place() {
        let activity = EmbeddedActivity {
            application_id: Snowflake(1),
            composite_instance_id: "i-5-gc-2-3".into(),
            launch_id: "5".into(),
            location: ActivityLocation {
                id: "gc-2-3".into(),
                kind: "gc".into(),
                channel_id: Snowflake(3),
                guild_id: Some(Snowflake(2)),
            },
            ..Default::default()
        };
        let url = activity_url(&activity);
        assert!(
            url.starts_with("https://1.discordsays.com/?instance_id=i-5-gc-2-3&location_id=gc-2-3")
        );
        assert!(url.contains("&platform=desktop&channel_id=3&guild_id=2"));
    }
}
