//! Messages: loading history, sending, editing, reactions, pins, read state,
//! threads and voice messages.

use std::time::{Duration, Instant};

use chrono::Utc;
use crabcord_api::models::{Message, MessageReference, PartialEmoji};
use crabcord_api::{Anchor, CreateMessage, MessagesQuery, Snowflake};
use crabcord_gateway::{Command, Event};
use crabcord_store::{Change, PendingMessage};
use gpui_kit::*;

use super::{PAGE_SIZE, Session, SessionEvent, on_tokio};
use crate::settings::AppSettings;

impl Session {
    /// Loads the newest page of a channel if it has never been loaded.
    pub fn ensure_messages(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.store.touch_channel(channel);
        if self.store.messages(channel).is_some_and(|c| c.loaded) {
            return;
        }
        self.fetch_messages(channel, None, cx);
    }

    pub fn load_older(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let Some(cache) = self.store.messages(channel) else {
            return;
        };
        if !cache.has_more_before {
            return;
        }
        if let Some(first) = cache.first().map(|m| m.id) {
            self.fetch_messages(channel, Some(Anchor::Before(first)), cx);
        }
    }

    pub fn load_newer(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let Some(cache) = self.store.messages(channel) else {
            return;
        };
        if !cache.has_more_after {
            return;
        }
        if let Some(last) = cache.last().map(|m| m.id) {
            self.fetch_messages(channel, Some(Anchor::After(last)), cx);
        }
    }

    /// Replaces a jumped-to window of history with the newest messages.
    pub fn jump_to_present(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.fetch_messages(channel, None, cx);
    }

    pub fn jump_to(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        self.fetch_messages(channel, Some(Anchor::Around(message)), cx);
    }

    fn fetch_messages(
        &mut self,
        channel: Snowflake,
        anchor: Option<Anchor>,
        cx: &mut Context<Self>,
    ) {
        let cooling_down = self
            .failed_loads
            .get(&channel)
            .is_some_and(|failed| failed.elapsed() < FAILED_LOAD_COOLDOWN);
        if cooling_down {
            return;
        }
        if !self.loading.insert(channel) {
            // A jump asked for while another page loads (opening a channel
            // to jump into it, or Jump To Present while paging back) follows
            // once that page lands.
            match anchor {
                Some(Anchor::Around(message)) => {
                    self.queued_jumps.insert(channel, Jump::To(message));
                }
                None => {
                    self.queued_jumps.insert(channel, Jump::Present);
                }
                _ => {}
            }
            return;
        }
        let client = self.client.clone();
        let query = MessagesQuery {
            limit: PAGE_SIZE,
            anchor,
        };
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.messages(channel, query).await }).await;
            this.update(cx, |this, cx| {
                this.loading.remove(&channel);
                if result.is_err() {
                    this.failed_loads.insert(channel, Instant::now());
                }
                let Some(page) = Self::report(result, cx) else {
                    return;
                };
                this.failed_loads.remove(&channel);
                this.store.remember_users(&page);
                this.request_missing_members(channel, &page);
                let latest = this
                    .store
                    .channels
                    .get(&channel)
                    .and_then(|c| c.last_message_id);
                let cache = this.store.messages_mut(channel);
                let limit = PAGE_SIZE as usize;
                match anchor {
                    None => cache.set_latest(page, limit),
                    Some(Anchor::Before(_)) => cache.prepend(page, limit),
                    Some(Anchor::After(_)) => cache.append_page(page, limit),
                    Some(Anchor::Around(_)) => {
                        let reached_latest = latest.is_some_and(|l| page.iter().any(|m| m.id == l));
                        cache.set_around(page, reached_latest);
                    }
                }
                cx.emit(SessionEvent::Changed(Change::Messages(channel)));
                cx.notify();
                let cache = this.store.messages(channel);
                match this.queued_jumps.remove(&channel) {
                    Some(Jump::To(message)) if cache.and_then(|c| c.find(message)).is_none() => {
                        this.fetch_messages(channel, Some(Anchor::Around(message)), cx);
                    }
                    Some(Jump::Present) if cache.is_some_and(|c| c.has_more_after) => {
                        this.fetch_messages(channel, None, cx);
                    }
                    _ => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Asks the gateway for the members behind messages we have no member
    /// data for, so their names get nicknames and role colours. Message
    /// history from the REST API doesn't include members; the web client
    /// fills them in the same way.
    fn request_missing_members(&mut self, channel: Snowflake, messages: &[Message]) {
        let Some(guild) = self.store.channels.get(&channel).and_then(|c| c.guild_id) else {
            return;
        };
        let mut missing: Vec<Snowflake> = Vec::new();
        for message in messages.iter().filter(|m| m.webhook_id.is_none()) {
            let user = message.author.id;
            if self.store.member(guild, user).is_none()
                && self.requested_members.insert((guild, user))
            {
                missing.push(user);
            }
        }
        // Discord accepts at most 100 user IDs per request.
        for user_ids in missing.chunks(100) {
            self.gateway.send(Command::RequestGuildMembers {
                guild_id: guild,
                user_ids: user_ids.to_vec(),
                query: None,
                limit: 0,
                presences: false,
            });
        }
    }

    pub fn send_message(
        &mut self,
        channel: Snowflake,
        request: CreateMessage,
        cx: &mut Context<Self>,
    ) {
        let Some(me) = self.store.me.as_ref().map(|me| me.user.clone()) else {
            return;
        };
        let nonce = request.nonce.clone().unwrap_or_default();
        let echo = Message {
            id: Snowflake::nonce(),
            channel_id: channel,
            author: me,
            content: request.content.clone(),
            timestamp: Utc::now(),
            ..Default::default()
        };
        self.store
            .messages_mut(channel)
            .pending
            .push(PendingMessage {
                nonce: nonce.clone(),
                message: echo,
                failed: false,
            });
        cx.emit(SessionEvent::Changed(Change::Messages(channel)));

        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let retry = request.clone();
            let mut result =
                on_tokio(async move { client.create_message(channel, request).await }).await;
            // Discord sometimes asks for a captcha (a first message to
            // someone new): the person solves it, and it goes again.
            if let Err(crabcord_api::Error::CaptchaRequired(challenge)) = &result {
                let challenge = challenge.clone();
                let solving = challenge.clone();
                let solved = cx
                    .background_executor()
                    .spawn(async move {
                        crabcord_login::captcha::solve(&solving.sitekey, solving.rqdata.as_deref())
                    })
                    .await;
                match solved {
                    Ok(Some(key)) => {
                        let answer = challenge.answer(key);
                        let client = this.update(cx, |this, _| this.client.clone());
                        if let Ok(client) = client {
                            result = on_tokio(async move {
                                client
                                    .create_message_with(channel, retry, Some(&answer))
                                    .await
                            })
                            .await;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => tracing::warn!("couldn't open the captcha: {err}"),
                }
            }
            this.update(cx, |this, cx| {
                match Self::report(result, cx) {
                    // Settle the send from the reply rather than waiting for
                    // the gateway echo, which a reconnect can lose; the echo
                    // is then a duplicate and ignored.
                    Some(message) => {
                        this.store
                            .messages_mut(channel)
                            .pending
                            .retain(|p| p.nonce != nonce);
                        this.store.apply(Event::MessageCreate(Box::new(message)));
                    }
                    None => {
                        let cache = this.store.messages_mut(channel);
                        if let Some(pending) = cache.pending.iter_mut().find(|p| p.nonce == nonce) {
                            pending.failed = true;
                        }
                    }
                }
                cx.emit(SessionEvent::Changed(Change::Messages(channel)));
            })
            .ok();
        })
        .detach();
    }

    /// Forwards `message` from `channel` to `destination`, then sends
    /// `comment` there if there is one, in that order like the web client.
    pub fn forward_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        destination: Snowflake,
        comment: String,
        cx: &mut Context<Self>,
    ) {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let sent = on_tokio(async move {
                let forward = CreateMessage::forward(guild, channel, message);
                let mut sent = vec![client.create_message(destination, forward).await?];
                if !comment.trim().is_empty() {
                    let comment = CreateMessage::text(comment.trim());
                    sent.push(client.create_message(destination, comment).await?);
                }
                crabcord_api::Result::Ok(sent)
            })
            .await;
            this.update(cx, |this, cx| {
                for message in Self::report(sent, cx).into_iter().flatten() {
                    this.store.apply(Event::MessageCreate(Box::new(message)));
                }
                cx.emit(SessionEvent::Changed(Change::Messages(destination)));
            })
            .ok();
        })
        .detach();
    }

    /// The channel's pins, if nothing was pinned or unpinned since they were
    /// fetched.
    pub fn cached_pins(&self, channel: Snowflake) -> Option<Vec<Message>> {
        let current = self.store.channels.get(&channel)?.last_pin_timestamp;
        let (fetched_at, pins) = self.pins.get(&channel)?;
        (*fetched_at == current).then(|| pins.clone())
    }

    pub fn remember_pins(&mut self, channel: Snowflake, pins: Vec<Message>) {
        let stamp = self
            .store
            .channels
            .get(&channel)
            .and_then(|c| c.last_pin_timestamp);
        self.pins.insert(channel, (stamp, pins));
    }

    pub fn edit_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        content: String,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, |client| async move {
            client.edit_message(channel, message, &content).await
        });
    }

    pub fn delete_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, |client| async move {
            client.delete_message(channel, message).await
        });
    }

    pub fn toggle_reaction(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        emoji: PartialEmoji,
        burst: bool,
        cx: &mut Context<Self>,
    ) {
        let reacted = self
            .store
            .messages(channel)
            .and_then(|c| c.find(message))
            .and_then(|m| m.reactions.iter().find(|r| r.emoji == emoji))
            .is_some_and(|r| if burst { r.me_burst } else { r.me });
        if reacted {
            self.fire(cx, move |client| async move {
                client
                    .remove_reaction(channel, message, &emoji, burst)
                    .await
            });
        } else {
            self.fire(cx, move |client| async move {
                client.add_reaction(channel, message, &emoji, burst).await
            });
        }
    }

    pub fn trigger_typing(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.fire(
            cx,
            |client| async move { client.trigger_typing(channel).await },
        );
    }

    /// Starts recording a voice message for `channel`.
    pub fn start_recording(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        let (input, gain) = (settings.input_device.clone(), settings.input_volume);
        self.recording = None;
        self.recording_turn += 1;
        let turn = self.recording_turn;
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_spawn(
                    async move { crabcord_voice::recorder::Recorder::start(input, gain) },
                )
                .await;
            this.update(cx, |this, cx| match started {
                // Discarded, sent or restarted while the microphone opened.
                Ok(_) if this.recording_turn != turn => {}
                Ok(recorder) => {
                    this.recording = Some((channel, recorder));
                    this.tick_recording(cx);
                    cx.notify();
                }
                Err(err) => cx.emit(SessionEvent::Error(
                    format!("Couldn't record a voice message: {err}").into(),
                )),
            })
            .ok();
        })
        .detach();
    }

    /// Redraws the recording's timer, and sends it at Discord's limit.
    fn tick_recording(&mut self, cx: &mut Context<Self>) {
        self._recording_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let going = this
                    .update(cx, |this, cx| {
                        let Some((_, recorder)) = &this.recording else {
                            return false;
                        };
                        if recorder.seconds() >= crabcord_voice::recorder::MAX_SECONDS {
                            this.send_recording(None, cx);
                            return false;
                        }
                        cx.emit(SessionEvent::RecordingTick);
                        true
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    pub fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        self.recording_turn += 1;
        self.recording = None;
        self._recording_tick = None;
        cx.notify();
    }

    /// Stops recording and sends the voice message, replying if asked.
    pub fn send_recording(&mut self, reply: Option<MessageReference>, cx: &mut Context<Self>) {
        self.recording_turn += 1;
        let Some((channel, recorder)) = self.recording.take() else {
            return;
        };
        self._recording_tick = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let clip = cx.background_spawn(async move { recorder.finish() }).await;
            this.update(cx, |this, cx| match clip {
                Ok(clip) if clip.duration_secs >= 0.5 => {
                    let mut request =
                        CreateMessage::voice_message(clip.ogg, clip.duration_secs, &clip.waveform);
                    request.message_reference = reply;
                    this.send_message(channel, request, cx);
                }
                // Too short to be anything but a misclick.
                Ok(_) => {}
                Err(err) => cx.emit(SessionEvent::Error(
                    format!("Couldn't record a voice message: {err}").into(),
                )),
            })
            .ok();
        })
        .detach();
    }

    /// Votes for `answers` on a poll (none takes the vote back). The counts
    /// change straight away, as in Discord, and change back if the vote
    /// is refused.
    pub fn vote_poll(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        answers: Vec<u64>,
        cx: &mut Context<Self>,
    ) {
        let cache = self.store.messages_mut(channel);
        let shown = cache.my_poll_votes(message);
        shift_poll_votes(cache, message, &shown, &answers);
        cx.emit(SessionEvent::Changed(Change::Messages(channel)));
        let votes = self.poll_votes.entry(message).or_insert(PollVotes {
            confirmed: shown,
            latest: 0,
        });
        votes.latest += 1;
        let turn = votes.latest;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let wanted = answers.clone();
            let result =
                on_tokio(async move { client.vote_poll(channel, message, &wanted).await }).await;
            this.update(cx, |this, cx| {
                let saved = Self::report(result, cx).is_some();
                let Some(votes) = this.poll_votes.get_mut(&message) else {
                    return;
                };
                if saved {
                    votes.confirmed = answers;
                }
                // A newer change is still on its way and will settle it.
                if votes.latest != turn {
                    return;
                }
                let confirmed = this
                    .poll_votes
                    .remove(&message)
                    .map_or_default(|votes| votes.confirmed);
                if !saved {
                    let cache = this.store.messages_mut(channel);
                    let shown = cache.my_poll_votes(message);
                    shift_poll_votes(cache, message, &shown, &confirmed);
                    cx.emit(SessionEvent::Changed(Change::Messages(channel)));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Marks a channel read locally right away and tells Discord shortly
    /// after, so a busy channel produces one ack per few seconds instead of
    /// one per message.
    pub fn ack(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let Some(message) = self.store.mark_read(channel) else {
            return;
        };
        cx.emit(SessionEvent::Changed(Change::ReadState(channel)));
        self.pending_acks.insert(channel, message);
        if self.ack_flush.is_some() {
            return;
        }
        self.ack_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ACK_DELAY).await;
            this.update(cx, |this, cx| {
                this.ack_flush = None;
                for (channel, message) in std::mem::take(&mut this.pending_acks) {
                    this.fire(cx, |client| async move {
                        client.ack_message(channel, message).await
                    });
                }
            })
            .ok();
        }));
    }

    pub fn set_pinned(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        if pinned {
            self.fire(cx, |client| async move {
                client.pin_message(channel, message).await
            });
        } else {
            self.fire(cx, |client| async move {
                client.unpin_message(channel, message).await
            });
        }
    }

    /// Marks everything from `message` onward as unread.
    pub fn mark_unread(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        let before = Snowflake(message.0.saturating_sub(1));
        // A read acknowledgment still waiting to go out would undo this.
        self.pending_acks.remove(&channel);
        let state = self.store.read_states.entry(channel).or_default();
        state.id = channel;
        state.last_message_id = Some(before);
        cx.emit(SessionEvent::Changed(Change::ReadState(channel)));
        cx.notify();
        self.fire(cx, |client| async move {
            client.mark_unread(channel, before, 0).await
        });
    }

    pub fn mark_guild_read(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        let channels: Vec<Snowflake> = self
            .store
            .guilds
            .get(&guild)
            .map_or_default(|g| g.channels.iter().chain(&g.threads).copied().collect());
        let store = &mut self.store;
        let acks: Vec<(Snowflake, Snowflake)> = channels
            .into_iter()
            .filter_map(|c| {
                let unread = store.is_unread(c) || store.mention_count(c) > 0;
                unread.then(|| store.mark_read(c)).flatten().map(|m| (c, m))
            })
            .collect();
        if acks.is_empty() {
            return;
        }
        cx.emit(SessionEvent::Changed(Change::Guild(guild)));
        cx.notify();
        // The bulk endpoint takes at most 100 entries per request.
        for chunk in acks.chunks(100).map(<[_]>::to_vec) {
            self.fire(cx, |client| async move { client.ack_bulk(&chunk).await });
        }
    }

    /// Publishes an announcement to the servers following its channel.
    pub fn publish(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let published = on_tokio(async move { client.crosspost(channel, message).await }).await;
            this.update(cx, |_, cx| {
                if Self::report(published, cx).is_some() {
                    cx.emit(SessionEvent::Notice("Published".into()));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts a thread on `message` named `name`, and passes its ID to
    /// `opened` once it exists.
    pub fn start_thread(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        name: String,
        opened: impl FnOnce(Snowflake, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let parent = self.store.channels.get(&channel);
        let announcement =
            parent.is_some_and(|c| c.kind == crabcord_api::models::ChannelType::GuildAnnouncement);
        let archive = parent
            .and_then(|c| c.default_auto_archive_duration)
            .unwrap_or(crabcord_api::threads::DEFAULT_AUTO_ARCHIVE);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let thread = on_tokio(async move {
                client
                    .start_thread(channel, message, &name, announcement, archive)
                    .await
            })
            .await;
            this.update(cx, |this, cx| {
                if let Some(thread) = Self::report(thread, cx) {
                    let id = thread.id;
                    this.store.apply(Event::ThreadCreate(Box::new(thread)));
                    cx.emit(SessionEvent::Changed(Change::Channels(None)));
                    opened(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Saves a message for later, or takes it out of the saved list.
    pub fn set_saved(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        saved: bool,
        cx: &mut Context<Self>,
    ) {
        if saved {
            self.store.saved_messages.insert(message);
        } else {
            self.store.saved_messages.remove(&message);
        }
        cx.emit(SessionEvent::Changed(Change::User));
        self.fire(cx, move |client| async move {
            if saved {
                client.save_message(channel, message).await
            } else {
                client.unsave_message(channel, message).await
            }
        });
    }

    /// Archives, unarchives, locks or unlocks a thread.
    pub fn set_thread_state(
        &mut self,
        thread: Snowflake,
        action: crabcord_api::threads::ThreadAction,
        cx: &mut Context<Self>,
    ) {
        let archived = self
            .store
            .channels
            .get(&thread)
            .and_then(|c| c.thread_metadata.as_ref())
            .is_some_and(|m| m.archived);
        let steps = crabcord_api::threads::patches(action, archived);
        self.fire(cx, move |client| async move {
            for step in steps {
                client.update_channel(thread, step).await?;
            }
            Ok(())
        });
    }
}

/// How long read acks are collected before being sent.
const ACK_DELAY: Duration = Duration::from_secs(3);

/// After a history request fails, scrolling won't retry it for this long.
const FAILED_LOAD_COOLDOWN: Duration = Duration::from_secs(10);

/// A history jump waiting for the page being loaded.
pub(super) enum Jump {
    To(Snowflake),
    Present,
}

/// Moves your poll votes on `message` from the `from` answers to `to`.
fn shift_poll_votes(
    cache: &mut crabcord_store::MessageCache,
    message: Snowflake,
    from: &[u64],
    to: &[u64],
) {
    for answer in from.iter().filter(|a| !to.contains(a)) {
        cache.poll_vote(message, *answer, -1, true);
    }
    for answer in to.iter().filter(|a| !from.contains(a)) {
        cache.poll_vote(message, *answer, 1, true);
    }
}

/// Your vote changes on a poll that Discord hasn't answered yet.
#[derive(Debug, Clone)]
pub(super) struct PollVotes {
    /// The answers Discord last accepted, to fall back to.
    confirmed: Vec<u64>,
    /// Counts changes, so only the newest one settles the poll.
    latest: u64,
}
