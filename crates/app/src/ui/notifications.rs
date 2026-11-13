//! Notification Settings for a server or a channel: which messages
//! notify you, as Discord offers them.

use crabcord_api::Snowflake;
use crabcord_api::models::NotificationLevel;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{NotificationChange, Session};
use crate::theme::palette;

/// What the settings are for.
#[derive(Debug, Clone, Copy)]
pub enum Notifying {
    Server(Snowflake),
    Channel {
        guild: Snowflake,
        channel: Snowflake,
    },
}

const LEVELS: [(&str, NotificationLevel); 3] = [
    ("All Messages", NotificationLevel::AllMessages),
    ("Only @mentions", NotificationLevel::OnlyMentions),
    ("Nothing", NotificationLevel::NoMessages),
];

pub fn open_notification_settings(
    session: Entity<Session>,
    target: Notifying,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let store = &session.read(cx).store;
        let guild = match target {
            Notifying::Server(guild) | Notifying::Channel { guild, .. } => guild,
        };
        let settings = store
            .guild_settings
            .get(&Some(guild))
            .cloned()
            .unwrap_or_default();
        let (title, current, mut choices) = match target {
            Notifying::Server(_) => (
                store
                    .guilds
                    .get(&guild)
                    .map(|g| g.properties.name.clone())
                    .unwrap_or_default(),
                // The server's own default, unless you've picked one.
                match settings.message_notifications {
                    NotificationLevel::Inherit => NotificationLevel::from(
                        store
                            .guilds
                            .get(&guild)
                            .map_or(0, |g| g.properties.default_message_notifications),
                    ),
                    level => level,
                },
                LEVELS.to_vec(),
            ),
            Notifying::Channel { channel, .. } => (
                format!(
                    "#{}",
                    store
                        .channels
                        .get(&channel)
                        .and_then(|c| c.name.clone())
                        .unwrap_or_default()
                ),
                settings
                    .channel_overrides
                    .iter()
                    .find(|o| o.channel_id == channel)
                    .map_or(NotificationLevel::Inherit, |o| o.message_notifications),
                LEVELS.to_vec(),
            ),
        };
        if matches!(target, Notifying::Channel { .. }) {
            choices.push(("Use Server Default", NotificationLevel::Inherit));
        }
        let change = {
            let session = session.clone();
            move |change: NotificationChange, cx: &mut App| {
                session.update(cx, |s, cx| s.change_notifications(Some(guild), change, cx));
            }
        };
        let levels = choices.into_iter().map(|(label, level)| {
            let change = change.clone();
            Button::new(label)
                .label(label)
                .map(|b| {
                    if current == level {
                        b.primary()
                    } else {
                        b.secondary()
                    }
                })
                .on_click(move |_, window, cx| {
                    let picked = match target {
                        Notifying::Server(_) => NotificationChange::Level(level),
                        Notifying::Channel { channel, .. } => {
                            NotificationChange::Channel(channel, level)
                        }
                    };
                    change(picked, cx);
                    window.refresh();
                })
        });
        let switch = |id: &'static str,
                      label: &'static str,
                      on: bool,
                      make: fn(bool) -> NotificationChange| {
            let change = change.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_sm().child(label))
                .child(
                    Switch::new(id)
                        .checked(on)
                        .on_click(move |value, window, cx| {
                            change(make(*value), cx);
                            window.refresh();
                        }),
                )
        };
        let server_only = matches!(target, Notifying::Server(_)).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(switch(
                    "suppress-everyone",
                    "Suppress @everyone and @here",
                    settings.suppress_everyone,
                    NotificationChange::SuppressEveryone,
                ))
                .child(switch(
                    "suppress-roles",
                    "Suppress all role @mentions",
                    settings.suppress_roles,
                    NotificationChange::SuppressRoles,
                ))
                .child(switch(
                    "hide-muted",
                    "Hide muted channels",
                    settings.hide_muted_channels,
                    NotificationChange::HideMutedChannels,
                ))
        });
        dialog
            .w(px(440.))
            .title(format!("Notification Settings — {title}"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text_muted)
                            .child("NOTIFY ME ABOUT"),
                    )
                    .child(div().flex().flex_wrap().gap_2().children(levels))
                    .children(server_only),
            )
    });
}
