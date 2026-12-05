//! Other people: profiles, notes, friends, DMs and message requests, and your
//! privacy settings.

use std::time::{Duration, Instant};

use crabcord_api::Snowflake;
use crabcord_api::models::{PartialEmoji, UserProfile};
use crabcord_gateway::Event;
use crabcord_store::Change;
use gpui_kit::*;

use super::{RelationshipAction, Session, SessionEvent, on_tokio};
use crate::settings::AppSettings;

impl Session {
    /// A profile fetched within the last few minutes, so reopening a card
    /// doesn't ask Discord again.
    pub fn cached_profile(&self, user: Snowflake, guild: Option<Snowflake>) -> Option<UserProfile> {
        let (fetched, profile) = self.profiles.get(&(user, guild))?;
        (fetched.elapsed() < PROFILE_TTL).then(|| profile.clone())
    }

    pub fn remember_profile(
        &mut self,
        user: Snowflake,
        guild: Option<Snowflake>,
        profile: UserProfile,
    ) {
        self.profiles
            .retain(|_, (fetched, _)| fetched.elapsed() < PROFILE_TTL);
        self.profiles
            .insert((user, guild), (Instant::now(), profile));
    }

    /// Removes a DM from the list. Anything but a one-to-one DM is refused:
    /// the request would delete a server channel.
    pub fn close_dm(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let is_dm = self
            .store
            .channels
            .get(&channel)
            .is_some_and(|c| c.kind == crabcord_api::models::ChannelType::Dm);
        if !is_dm {
            return;
        }
        self.fire(cx, |client| async move { client.close_dm(channel).await });
    }

    /// Leaves the group DM `channel`, without telling the others if
    /// `silent`.
    pub fn leave_group_dm(&mut self, channel: Snowflake, silent: bool, cx: &mut Context<Self>) {
        let is_group = self
            .store
            .channels
            .get(&channel)
            .is_some_and(|c| c.kind == crabcord_api::models::ChannelType::GroupDm);
        if !is_group {
            return;
        }
        self.fire(cx, move |client| async move {
            client.leave_group_dm(channel, silent).await
        });
    }

    /// Accepts a message request; it becomes an ordinary DM.
    pub fn accept_message_request(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        if let Some(c) = self.store.channels.get_mut(&channel) {
            c.is_message_request = false;
        }
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.accept_message_request(channel).await
        });
    }

    /// Ignores a message request, which closes it.
    pub fn ignore_message_request(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.store.private_channels.retain(|c| *c != channel);
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.ignore_message_request(channel).await
        });
    }

    /// Changes a Privacy & Safety setting, showing it straight away.
    pub fn set_privacy(&mut self, change: crabcord_api::proto::Privacy, cx: &mut Context<Self>) {
        self.store.settings.privacy.merge(change);
        cx.notify();
        let body = crabcord_api::proto::encode_privacy_update(&change);
        self.fire(cx, move |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// Fetches your note on `user` unless it's known.
    pub fn load_note(&mut self, user: Snowflake, cx: &mut Context<Self>) {
        if self.store.user_notes.contains_key(&user) {
            return;
        }
        self.store.user_notes.insert(user, String::new());
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let note = on_tokio(async move { client.user_note(user).await }).await;
            this.update(cx, |this, cx| match note {
                Ok(note) => {
                    this.store.user_notes.insert(user, note.unwrap_or_default());
                    cx.emit(SessionEvent::Changed(Change::User));
                }
                // Try again next time the profile opens.
                Err(_) => {
                    this.store.user_notes.remove(&user);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Names a friend for you alone; empty goes back to their own name.
    pub fn set_friend_nickname(
        &mut self,
        user: Snowflake,
        nickname: String,
        cx: &mut Context<Self>,
    ) {
        let nickname = (!nickname.is_empty()).then_some(nickname);
        if let Some(relationship) = self.store.relationships.get_mut(&user) {
            relationship.nickname.clone_from(&nickname);
        }
        cx.notify();
        self.fire(cx, move |client| async move {
            client.set_friend_nickname(user, nickname.as_deref()).await
        });
    }

    pub fn set_note(&mut self, user: Snowflake, note: String, cx: &mut Context<Self>) {
        if self.store.user_notes.get(&user) == Some(&note) {
            return;
        }
        self.store.user_notes.insert(user, note.clone());
        self.fire(cx, move |client| async move {
            client.set_user_note(user, &note).await
        });
    }

    /// The language Discord speaks to you in.
    pub fn set_locale(&mut self, locale: String, cx: &mut Context<Self>) {
        let body = crabcord_api::proto::encode_locale_update(&locale);
        self.store.settings.locale = Some(locale);
        cx.notify();
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    pub fn relationship_action(&mut self, action: RelationshipAction, cx: &mut Context<Self>) {
        match action {
            RelationshipAction::Accept(user) => {
                self.fire(cx, |client| async move { client.add_friend(user).await });
            }
            RelationshipAction::Remove(user) => self.fire(cx, |client| async move {
                client.remove_relationship(user).await
            }),
            RelationshipAction::Block(user) => {
                self.fire(cx, |client| async move { client.block_user(user).await });
            }
        }
    }

    /// Sends a friend request; the callback receives an error message on failure.
    pub fn send_friend_request(
        &mut self,
        username: String,
        cx: &mut Context<Self>,
        done: impl FnOnce(Result<(), String>, &mut App) + 'static,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |_, cx| {
            let result = on_tokio(async move { client.send_friend_request(&username).await }).await;
            let result = result.map_err(|err| match err {
                crabcord_api::Error::Api { body, .. } if !body.message.is_empty() => body.message,
                other => other.to_string(),
            });
            cx.update(|cx| done(result, cx));
        })
        .detach();
    }

    /// Opens (creating if needed) a DM with `user`, then calls `then` with it.
    pub fn open_dm(
        &mut self,
        user: Snowflake,
        cx: &mut Context<Self>,
        then: impl FnOnce(Snowflake, &mut App) + 'static,
    ) {
        let existing = self.store.private_channels.iter().copied().find(|id| {
            self.store.channels.get(id).is_some_and(|c| {
                c.kind == crabcord_api::models::ChannelType::Dm && c.recipient_ids == [user]
            })
        });
        if let Some(channel) = existing {
            cx.defer(move |cx| then(channel, cx));
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.create_dm(user).await }).await;
            let channel = this
                .update(cx, |this, cx| {
                    let channel = Self::report(result, cx)?;
                    let id = channel.id;
                    this.store.apply(Event::ChannelCreate(Box::new(channel)));
                    cx.emit(SessionEvent::Changed(Change::Channels(None)));
                    cx.notify();
                    Some(id)
                })
                .ok()
                .flatten();
            if let Some(channel) = channel {
                cx.update(|cx| then(channel, cx));
            }
        })
        .detach();
    }
}

impl Session {
    /// Takes up the emoji the account uses most, as Discord's other clients
    /// count them, for Frequently Used and the quick reactions.
    pub(super) fn load_frequent_emoji(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let Ok(encoded) = on_tokio(async move { client.frecency_settings().await }).await
            else {
                return;
            };
            let Some(uses) = crabcord_api::proto::decode_emoji_frecency(&encoded) else {
                return;
            };
            this.update(cx, |this, cx| {
                let emoji: Vec<PartialEmoji> = uses
                    .iter()
                    .filter_map(|used| this.emoji_for_key(&used.key))
                    .collect();
                if emoji.is_empty() {
                    return;
                }
                AppSettings::update(cx, |s| {
                    // The account's order first, then what was picked here
                    // that it doesn't know of.
                    let local = std::mem::take(&mut s.frequent_emoji);
                    s.frequent_emoji = emoji;
                    for picked in local.iter().rev() {
                        if !s
                            .frequent_emoji
                            .iter()
                            .any(|e| e.reaction_key() == picked.reaction_key())
                        {
                            s.frequent_emoji.push(picked.clone());
                        }
                    }
                    s.frequent_emoji.truncate(crate::settings::FREQUENT_EMOJI);
                });
            })
            .ok();
        })
        .detach();
    }

    /// The emoji a frecency key names: a custom emoji's id, or a Unicode
    /// emoji's name.
    fn emoji_for_key(&self, key: &str) -> Option<PartialEmoji> {
        if let Ok(id) = key.parse::<u64>() {
            let id = Snowflake(id);
            let emoji = self
                .store
                .guilds
                .values()
                .flat_map(|g| g.emojis.iter())
                .find(|e| e.id == Some(id))?;
            return Some(PartialEmoji {
                id: Some(id),
                name: emoji.name.clone(),
                animated: emoji.animated,
            });
        }
        let emoji = emojis::get_by_shortcode(key)?;
        Some(PartialEmoji::unicode(emoji.as_str()))
    }
}

/// How long a fetched profile is reused.
const PROFILE_TTL: Duration = Duration::from_secs(5 * 60);
