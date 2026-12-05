//! Servers and channels: notification settings, moderation, ordering,
//! invites, previews, and creating or deleting them.

use std::time::Duration;

use chrono::Utc;
use crabcord_api::{CreateMessage, Snowflake};
use crabcord_store::Change;
use gpui_kit::*;

use super::{
    InvitePreview, ModerationAction, NotificationChange, OPT_IN_CHANNELS_ON, OPT_IN_ENABLED,
    Session, SessionEvent, on_tokio,
};

impl Session {
    /// What [`Self::fetch_invite`] has found out about an invite so far.
    pub fn invite(&self, code: &str) -> Option<&InvitePreview> {
        self.invites.get(code)
    }

    /// Loads an invite's preview unless it was already asked for.
    pub fn fetch_invite(&mut self, code: &str, cx: &mut Context<Self>) {
        if self.invites.contains_key(code) {
            return;
        }
        self.invites.insert(code.to_owned(), InvitePreview::Loading);
        let client = self.client.clone();
        let code = code.to_owned();
        cx.spawn(async move |this, cx| {
            let mut preview = None;
            // A network or rate-limit error says nothing about the invite;
            // try again a little later.
            let mut delays = INVITE_RETRY_DELAYS.into_iter();
            loop {
                let (client, fetch) = (client.clone(), code.clone());
                match on_tokio(async move { client.invite(&fetch).await }).await {
                    Ok(invite) => preview = Some(InvitePreview::Valid(Box::new(invite))),
                    Err(crabcord_api::Error::Api { status: 404, .. }) => {
                        preview = Some(InvitePreview::Invalid);
                    }
                    Err(err) => {
                        tracing::debug!(%code, "invite preview failed: {err}");
                        if let Some(delay) = delays.next() {
                            cx.background_executor().timer(delay).await;
                            continue;
                        }
                    }
                }
                break;
            }
            this.update(cx, |this, cx| {
                match preview {
                    Some(preview) => {
                        this.invites.insert(code, preview);
                    }
                    // Forget it, so the chat can ask again when next opened.
                    None => {
                        this.invites.remove(&code);
                    }
                }
                cx.emit(SessionEvent::InvitesResolved);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Mutes `guild` for `mute` (None unmutes it).
    pub fn set_guild_muted(
        &mut self,
        guild: Snowflake,
        mute: Option<MuteFor>,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, |client| async move {
            client
                .update_guild_settings(Some(guild), mute_body(mute))
                .await
        });
    }

    /// Changes your notification settings in `guild` (None for DMs): here
    /// at once, then on Discord.
    pub fn change_notifications(
        &mut self,
        guild: Option<Snowflake>,
        change: NotificationChange,
        cx: &mut Context<Self>,
    ) {
        use crabcord_api::models::{ChannelOverride, UserGuildSettings};
        let settings =
            self.store
                .guild_settings
                .entry(guild)
                .or_insert_with(|| UserGuildSettings {
                    guild_id: guild,
                    ..Default::default()
                });
        let body = match change {
            NotificationChange::Level(level) => {
                settings.message_notifications = level;
                serde_json::json!({ "message_notifications": u8::from(level) })
            }
            NotificationChange::SuppressEveryone(on) => {
                settings.suppress_everyone = on;
                serde_json::json!({ "suppress_everyone": on })
            }
            NotificationChange::SuppressRoles(on) => {
                settings.suppress_roles = on;
                serde_json::json!({ "suppress_roles": on })
            }
            NotificationChange::HideMutedChannels(on) => {
                settings.hide_muted_channels = on;
                serde_json::json!({ "hide_muted_channels": on })
            }
            NotificationChange::OptIn(channel, on) => {
                let flags = match settings
                    .channel_overrides
                    .iter_mut()
                    .find(|o| o.channel_id == channel)
                {
                    Some(found) => {
                        found.flags = if on {
                            found.flags | OPT_IN_ENABLED
                        } else {
                            found.flags & !OPT_IN_ENABLED
                        };
                        found.flags
                    }
                    None => {
                        let flags = if on { OPT_IN_ENABLED } else { 0 };
                        settings.channel_overrides.push(ChannelOverride {
                            channel_id: channel,
                            flags,
                            message_notifications: crabcord_api::models::NotificationLevel::Inherit,
                            ..Default::default()
                        });
                        flags
                    }
                };
                serde_json::json!({ "channel_overrides": { channel.to_string(): { "flags": flags } } })
            }
            NotificationChange::PickedChannelsOnly(on) => {
                // Exactly one of the pair is set once you've chosen.
                const OPT_IN_CHANNELS_OFF: u64 = 1 << 13;
                settings.flags &= !(OPT_IN_CHANNELS_ON | OPT_IN_CHANNELS_OFF);
                settings.flags |= if on {
                    OPT_IN_CHANNELS_ON
                } else {
                    OPT_IN_CHANNELS_OFF
                };
                serde_json::json!({ "flags": settings.flags })
            }
            NotificationChange::Channel(channel, level) => {
                match settings
                    .channel_overrides
                    .iter_mut()
                    .find(|o| o.channel_id == channel)
                {
                    Some(found) => found.message_notifications = level,
                    None => settings.channel_overrides.push(ChannelOverride {
                        channel_id: channel,
                        message_notifications: level,
                        ..Default::default()
                    }),
                }
                serde_json::json!({ "channel_overrides": {
                    channel.to_string(): { "message_notifications": u8::from(level) }
                } })
            }
        };
        cx.emit(SessionEvent::Changed(Change::Channels(guild)));
        cx.notify();
        self.fire(cx, |client| async move {
            client.update_guild_settings(guild, body).await
        });
    }

    /// Mutes `channel` for `mute` (None unmutes it).
    pub fn set_channel_muted(
        &mut self,
        channel: Snowflake,
        mute: Option<MuteFor>,
        cx: &mut Context<Self>,
    ) {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        self.fire(cx, |client| async move {
            client
                .update_guild_settings(
                    guild,
                    serde_json::json!({ "channel_overrides": { channel.to_string(): mute_body(mute) } }),
                )
                .await
        });
    }

    pub fn moderate(&mut self, action: ModerationAction, cx: &mut Context<Self>) {
        match action {
            ModerationAction::Kick { guild, user } => {
                self.fire(
                    cx,
                    |client| async move { client.kick_member(guild, user).await },
                );
            }
            ModerationAction::Ban {
                guild,
                user,
                delete_seconds,
            } => self.fire(cx, |client| async move {
                client.ban_member(guild, user, delete_seconds).await
            }),
            ModerationAction::Timeout {
                guild,
                user,
                seconds,
            } => {
                let until = (seconds > 0)
                    .then(|| Utc::now() + chrono::Duration::seconds(i64::from(seconds)));
                self.fire(cx, |client| async move {
                    client.timeout_member(guild, user, until).await
                });
            }
            ModerationAction::Nickname { guild, user, nick } => self
                .fire(cx, |client| async move {
                    client.set_nickname(guild, user, nick.as_deref()).await
                }),
            ModerationAction::ServerAvatar { guild, avatar } => self
                .fire(cx, |client| async move {
                    client.set_server_avatar(guild, avatar.as_deref()).await
                }),
            ModerationAction::Role {
                guild,
                user,
                role,
                on,
            } => {
                // Shown at once; the member update that follows confirms it.
                if let Some(member) = self
                    .store
                    .guilds
                    .get_mut(&guild)
                    .and_then(|g| g.members.get_mut(&user))
                {
                    member.roles.retain(|r| *r != role);
                    if on {
                        member.roles.push(role);
                    }
                }
                cx.notify();
                self.fire(cx, |client| async move {
                    client.set_member_role(guild, user, role, on).await
                });
            }
        }
    }

    pub fn open_server_settings(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::OpenServerSettings(guild));
    }

    /// Has an announcement channel's posts appear in `target` too.
    pub fn follow_channel(
        &mut self,
        channel: Snowflake,
        target: Snowflake,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let followed =
                on_tokio(async move { client.follow_channel(channel, target).await }).await;
            this.update(cx, |_, cx| {
                if Self::report(followed, cx).is_some() {
                    cx.emit(SessionEvent::Notice(
                        "Following; new posts will show up there".into(),
                    ));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Moves a server before `before` in the rail, and has Discord keep it.
    pub fn move_guild(&mut self, guild: Snowflake, before: Snowflake, cx: &mut Context<Self>) {
        if let Some(folders) = self.store.move_guild(guild, before) {
            self.save_rail(&folders, cx);
        }
    }

    /// Moves a server out to just before `folder` in the rail.
    pub fn move_guild_before_folder(
        &mut self,
        guild: Snowflake,
        folder: i64,
        cx: &mut Context<Self>,
    ) {
        if let Some(folders) = self.store.move_guild_before_folder(guild, folder) {
            self.save_rail(&folders, cx);
        }
    }

    /// Moves a folder before the server `before` in the rail.
    pub fn move_folder(&mut self, folder: i64, before: Snowflake, cx: &mut Context<Self>) {
        if let Some(folders) = self.store.move_folder(folder, before) {
            self.save_rail(&folders, cx);
        }
    }

    fn save_rail(&mut self, folders: &[crabcord_api::proto::GuildFolder], cx: &mut Context<Self>) {
        cx.emit(SessionEvent::Changed(Change::Guilds));
        cx.notify();
        let body = crabcord_api::proto::encode_folders_update(folders);
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// Moves a channel (or category) before another in the channel list.
    pub fn move_channel(&mut self, channel: Snowflake, before: Snowflake, cx: &mut Context<Self>) {
        let Some(guild) = self.store.channels.get(&channel).and_then(|c| c.guild_id) else {
            return;
        };
        let Some(arrangement) = self.store.move_channel(channel, before) else {
            return;
        };
        cx.emit(SessionEvent::Changed(Change::Channels(Some(guild))));
        cx.notify();
        self.fire(cx, |client| async move {
            client.arrange_channels(guild, &arrangement).await
        });
    }

    /// Sends `user` an invite to `guild` in a DM.
    pub fn invite_user(&mut self, guild: Snowflake, user: Snowflake, cx: &mut Context<Self>) {
        let channel = self
            .store
            .channel_groups(guild)
            .iter()
            .flat_map(|group| group.channels.iter())
            .find(|c| {
                self.store
                    .permissions_in(c.id)
                    .contains(crabcord_api::Permissions::CREATE_INSTANT_INVITE)
            })
            .map(|c| c.id);
        let Some(channel) = channel else {
            return;
        };
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let invite = on_tokio(async move { client.create_invite(channel).await }).await;
            this.update(cx, |this, cx| {
                let Some(invite) = Self::report(invite, cx) else {
                    return;
                };
                let link = format!("https://discord.gg/{}", invite.code);
                let session = cx.entity();
                this.open_dm(user, cx, move |dm, cx| {
                    session.update(cx, |this, cx| {
                        let request = CreateMessage {
                            content: link,
                            nonce: Some(Snowflake::nonce().to_string()),
                            ..Default::default()
                        };
                        this.send_message(dm, request, cx);
                        cx.emit(SessionEvent::Notice("Invite sent".into()));
                    });
                });
            })
            .ok();
        })
        .detach();
    }

    /// Changes a channel's `name`, `topic` or `rate_limit_per_user`.
    pub fn update_channel(
        &mut self,
        channel: Snowflake,
        fields: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, move |client| async move {
            client.update_channel(channel, fields).await
        });
    }

    /// Sets a permission override on a channel, showing it straight away.
    pub fn set_overwrite(
        &mut self,
        channel: Snowflake,
        overwrite: crabcord_api::models::PermissionOverwrite,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = self.store.channels.get_mut(&channel) {
            c.permission_overwrites.retain(|o| o.id != overwrite.id);
            c.permission_overwrites.push(overwrite.clone());
        }
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.set_overwrite(channel, &overwrite).await
        });
    }

    pub fn delete_overwrite(
        &mut self,
        channel: Snowflake,
        target: Snowflake,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = self.store.channels.get_mut(&channel) {
            c.permission_overwrites.retain(|o| o.id != target);
        }
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.delete_overwrite(channel, target).await
        });
    }

    /// Creates a server; it shows up in the rail when the gateway sends it.
    pub fn create_guild(&mut self, name: String, cx: &mut Context<Self>) {
        self.fire(cx, move |client| async move {
            client.create_guild(&name, None).await.map(drop)
        });
    }

    /// Creates a channel of `kind` (0 text, 2 voice, 4 category), in the
    /// category `parent` if given.
    pub fn create_channel(
        &mut self,
        guild: Snowflake,
        name: String,
        kind: u8,
        parent: Option<Snowflake>,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, move |client| async move {
            client
                .create_channel(guild, &name, kind, parent)
                .await
                .map(drop)
        });
    }

    pub fn delete_channel(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.fire(cx, move |client| async move {
            client.delete_channel(channel).await
        });
    }

    pub fn leave_guild(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        self.fire(cx, |client| async move { client.leave_guild(guild).await });
    }

    /// Previews a server from Discovery: it's shown once it arrives.
    pub fn preview_guild(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        let Some(session_id) = self.store.session_id.clone() else {
            return;
        };
        self.store.previewing.insert(guild);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let previewed =
                on_tokio(async move { client.preview_guild(guild, &session_id).await }).await;
            this.update(cx, |this, cx| match previewed {
                // Unless it came before the answer did, it's shown when
                // it arrives.
                Ok(()) if this.store.guilds.contains_key(&guild) => {
                    cx.emit(SessionEvent::ShowPreview(guild));
                }
                Ok(()) => {}
                Err(err) => {
                    this.store.previewing.remove(&guild);
                    cx.emit(SessionEvent::Error(
                        format!("Couldn't preview the server: {err}").into(),
                    ));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Stops previewing `guild`, which then goes away.
    pub fn stop_previewing(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        if self.store.previewing.contains(&guild) {
            self.fire(
                cx,
                |client| async move { client.stop_previewing(guild).await },
            );
        }
    }

    /// Joins the server being previewed. A server that asks for a captcha
    /// is opened in the browser to join there.
    pub fn join_previewed(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let name = self
            .store
            .guilds
            .get(&guild)
            .map_or_default(|g| g.properties.name.clone());
        cx.spawn(async move |this, cx| {
            let joined = on_tokio(async move { client.join_guild(guild).await }).await;
            this.update(cx, |this, cx| match joined {
                Ok(()) => {
                    this.store.previewing.remove(&guild);
                    cx.emit(SessionEvent::Notice(format!("Joined {name}").into()));
                    cx.notify();
                }
                Err(err) => {
                    tracing::warn!("couldn't join {name}: {err}");
                    cx.open_url(&format!("https://discord.com/channels/{guild}"));
                    cx.emit(SessionEvent::Notice(
                        format!("Opened {name} in your browser to join").into(),
                    ));
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Waits before each retry of a failed invite lookup.
const INVITE_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];

/// How long a mute lasts, as Discord's Mute menus offer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuteFor {
    Minutes(i64),
    UntilTurnedOff,
}

impl MuteFor {
    /// Discord's choices, in its order.
    pub const CHOICES: [(Self, &'static str); 6] = [
        (Self::Minutes(15), "For 15 Minutes"),
        (Self::Minutes(60), "For 1 Hour"),
        (Self::Minutes(180), "For 3 Hours"),
        (Self::Minutes(480), "For 8 Hours"),
        (Self::Minutes(1440), "For 24 Hours"),
        (Self::UntilTurnedOff, "Until I turn it back on"),
    ];
}

/// The settings change for a mute: Discord's `mute_config` holds when it
/// ends and the length chosen (-1 for none).
fn mute_body(mute: Option<MuteFor>) -> serde_json::Value {
    match mute {
        None => serde_json::json!({ "muted": false }),
        Some(MuteFor::UntilTurnedOff) => serde_json::json!({
            "muted": true,
            "mute_config": { "selected_time_window": -1, "end_time": null },
        }),
        Some(MuteFor::Minutes(minutes)) => {
            let end = Utc::now() + chrono::Duration::minutes(minutes);
            serde_json::json!({
                "muted": true,
                "mute_config": { "selected_time_window": minutes * 60, "end_time": end.to_rfc3339() },
            })
        }
    }
}

#[cfg(test)]
mod mute_tests {
    use super::{MuteFor, mute_body};

    #[test]
    fn mutes_say_how_long_they_last() {
        assert_eq!(mute_body(None), serde_json::json!({ "muted": false }));
        let forever = mute_body(Some(MuteFor::UntilTurnedOff));
        assert_eq!(forever["mute_config"]["selected_time_window"], -1);
        assert!(forever["mute_config"]["end_time"].is_null());
        let hour = mute_body(Some(MuteFor::Minutes(60)));
        assert_eq!(hour["muted"], true);
        assert_eq!(hour["mute_config"]["selected_time_window"], 3600);
        assert!(hour["mute_config"]["end_time"].is_string());
    }
}
