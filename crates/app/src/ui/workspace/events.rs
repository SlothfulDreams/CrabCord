//! What the workspace does when the session reports something: notices,
//! notifications, calls, and apps asking for access.

use std::rc::Rc;

use crabcord_store::Change;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::Workspace;
use crate::session::{Session, SessionEvent};
use crate::settings::AppSettings;

impl Workspace {
    pub(super) fn on_session_event(
        &mut self,
        _: &Entity<Session>,
        event: &SessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SessionEvent::Changed(Change::Ready) => {
                // The selected guild or channel may be gone after a re-identify.
                let store = &self.session.read(cx).store;
                if self
                    .selected_guild
                    .is_some_and(|g| !store.guilds.contains_key(&g))
                {
                    self.selected_guild = None;
                }
                if let Some(chat) = &self.chat
                    && !store.channels.contains_key(&chat.read(cx).channel())
                {
                    self.chat = None;
                }
                self.recent_chats
                    .retain(|chat| store.channels.contains_key(&chat.read(cx).channel()));
                // Reopen where the last session left off, once.
                if !self.restored {
                    self.restored = true;
                    if let Some(channel) = AppSettings::get(cx).last_channel {
                        self.open_channel_anywhere(channel, window, cx);
                    }
                }
                cx.notify();
            }
            // The open channel was deleted or the DM closed.
            SessionEvent::Changed(Change::Channels(_)) => {
                let store = &self.session.read(cx).store;
                self.recent_chats
                    .retain(|chat| store.channels.contains_key(&chat.read(cx).channel()));
                let gone = self
                    .current_channel(cx)
                    .is_some_and(|c| !store.channels.contains_key(&c));
                if gone {
                    self.chat = None;
                    self.forum = None;
                    if self.selected_guild.is_none() {
                        self.show_friends(window, cx);
                    }
                }
                // Names in the user panel's call details may have changed.
                cx.notify();
            }
            // The user panel shows the user's name, avatar and call location.
            SessionEvent::Changed(Change::User | Change::Guild(_) | Change::Guilds) => {
                cx.notify();
            }
            SessionEvent::ShowBoosts(guild) => {
                let session = self.session.clone();
                let guild = *guild;
                self.boosts =
                    Some(cx.new(|_| crate::ui::server_boosts::ServerBoosts::new(session, guild)));
                cx.notify();
            }
            SessionEvent::OpenServerSettings(guild) => {
                self.open_server_settings(*guild, window, cx);
            }
            SessionEvent::CreateEvent(guild) => {
                self.open_server_settings(*guild, window, cx);
                if let Some((view, _)) = &self.server_settings {
                    view.update(cx, |view, cx| view.show_events(cx));
                }
            }
            SessionEvent::OpenModal(modal) => {
                crate::ui::dialogs::app_modal::open_app_modal(
                    self.session.clone(),
                    modal.clone(),
                    window,
                    cx,
                );
            }
            SessionEvent::AuthorizeActivity {
                app,
                scopes,
                nonce,
                args,
            } => open_activity_authorize(
                self.session.clone(),
                app.clone(),
                scopes,
                nonce.clone(),
                args.clone(),
                window,
                cx,
            ),
            SessionEvent::OpenActivityLink(url) => {
                crate::ui::links::open_masked(url.to_string(), window, cx);
            }
            SessionEvent::Speak {
                channel,
                text,
                tts,
                notifies,
            } => {
                let settings = AppSettings::get(cx);
                let open = self
                    .shown_chat()
                    .is_some_and(|chat| chat.read(cx).channel() == *channel);
                let read = settings.tts_notifications.reads(open, *notifies);
                if settings.sounds_enabled() && (read || *tts && settings.tts && open) {
                    crate::tts::speak(text);
                }
            }
            SessionEvent::Notify {
                channel,
                title,
                body,
            } => {
                let enabled = AppSettings::get(cx).notifications_enabled();
                let viewing = !enabled
                    || window.is_window_active()
                        && self
                            .shown_chat()
                            .is_some_and(|chat| chat.read(cx).channel() == *channel);
                if !viewing {
                    cx.show_system_notification(SystemNotification {
                        tag: format!("channel-{channel}").into(),
                        title: title.clone(),
                        body: body.clone(),
                        actions: Vec::new(),
                    });
                }
            }
            SessionEvent::Error(message) | SessionEvent::Notice(message) => {
                window.push_notification(message.clone(), cx);
            }
            SessionEvent::OpenChannel(channel) => {
                self.open_channel_anywhere(*channel, window, cx);
            }
            SessionEvent::Mention(user) => {
                if let Some(chat) = self.shown_chat().cloned() {
                    let mention = format!("<@{user}> ");
                    chat.update(cx, |chat, cx| chat.insert_text(&mention, window, cx));
                }
            }
            SessionEvent::ShowPreview(guild) => {
                // Discovery, where it was asked for, makes way for it.
                window.close_dialog(cx);
                self.select_guild(Some(*guild), window, cx);
            }
            _ => {}
        }
    }
}

/// What an OAuth2 scope lets an app do, in words.
fn scope_description(scope: &str) -> &str {
    match scope {
        "identify" => "Know your username, avatar and banner",
        "email" => "Know your email address",
        "guilds" => "Know what servers you're in",
        "guilds.members.read" => "Read your member details in servers",
        "connections" => "Know your linked accounts",
        "rpc.voice.read" => "Know who's talking in your calls",
        "rpc.activities.write" | "activities.write" => "Show what you're doing in it",
        "applications.commands" => "Use its commands",
        "relationships.read" => "Know who your friends are",
        other => other,
    }
}

/// Asks whether an activity may access your account, like Discord's
/// authorization screen; the answer goes back to the activity either way.
fn open_activity_authorize(
    session: Entity<Session>,
    app: String,
    scopes: &[String],
    nonce: String,
    args: serde_json::Value,
    window: &mut Window,
    cx: &mut App,
) {
    let lines: Vec<String> = scopes
        .iter()
        .map(|s| format!("• {}", scope_description(s)))
        .collect();
    let answered = Rc::new(std::cell::Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (approve, decline) = (session.clone(), session.clone());
        let (nonce_ok, args_ok) = (nonce.clone(), args.clone());
        let (nonce_no, args_no) = (nonce.clone(), args.clone());
        let (answered_ok, answered_no) = (answered.clone(), answered.clone());
        dialog
            .title(format!("{app} wants to access your Discord account"))
            .description(format!("It will be able to:\n{}", lines.join("\n")))
            .ok_text("Authorize")
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                answered_ok.set(true);
                let (nonce, args) = (nonce_ok.clone(), args_ok.clone());
                approve.update(cx, |s, cx| {
                    s.answer_activity_authorize(nonce, args, true, cx);
                });
                true
            })
            .on_close(move |_, _, cx| {
                if !answered_no.replace(true) {
                    let (nonce, args) = (nonce_no.clone(), args_no.clone());
                    decline.update(cx, |s, cx| {
                        s.answer_activity_authorize(nonce, args, false, cx);
                    });
                }
            })
    });
}
