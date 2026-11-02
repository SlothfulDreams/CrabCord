//! Invite cards under messages that link a server invite.
//!
//! "Join" opens the invite in the browser rather than accepting it here:
//! joining usually asks for a captcha, which CrabCord doesn't show.

use crabcord_api::models::{GuildProperties, Invite};
use crabcord_store::Store;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::chat::{ChatEvent, ChatView};
use super::{format_count, tip};
use crate::session::InvitePreview;
use crate::theme::palette;

pub fn render_invite(
    store: &Store,
    preview: &InvitePreview,
    cx: &Context<ChatView>,
) -> Option<AnyElement> {
    match preview {
        InvitePreview::Loading => None,
        InvitePreview::Invalid => Some(invalid_invite()),
        InvitePreview::Valid(invite) => {
            let guild = invite.guild.as_ref()?;
            Some(guild_invite(store, invite, guild, cx))
        }
    }
}

/// The card's frame and its "YOU'VE BEEN INVITED…" heading.
fn card(heading: &'static str) -> Div {
    let palette = palette();
    div()
        .max_w(px(432.))
        .p_4()
        .rounded_lg()
        .bg(palette.sidebar)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_muted)
                .child(heading),
        )
}

fn invalid_invite() -> AnyElement {
    let palette = palette();
    card("YOU RECEIVED AN INVITE, BUT...")
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .flex_none()
                        .size(px(50.))
                        .rounded_xl()
                        .bg(palette.input),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.danger)
                                .child("Invalid Invite"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(palette.text_muted)
                                .child("Try sending a new invite!"),
                        ),
                ),
        )
        .into_any_element()
}

fn guild_invite(
    store: &Store,
    invite: &Invite,
    guild: &GuildProperties,
    cx: &Context<ChatView>,
) -> AnyElement {
    let palette = palette();
    let joined = store.guilds.contains_key(&guild.id);
    let channel = invite
        .channel
        .as_ref()
        .map(|c| c.id)
        .filter(|id| store.channels.contains_key(id));

    let icon = match guild.icon_url(128) {
        Some(url) => img(url)
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(palette.accent)
            .text_color(gpui::white())
            .child(guild.acronym())
            .into_any_element(),
    };
    let count = |color: Hsla, count: Option<u64>, label: &'static str| {
        count.map(|count| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().size(px(8.)).rounded_full().bg(color))
                .child(format!("{} {label}", format_count(count)))
        })
    };

    let button = div()
        .id(SharedString::from(format!("invite-{}", invite.code)))
        .flex_none()
        .h(px(40.))
        .px_5()
        .flex()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .bg(palette.online)
        .hover(|s| s.opacity(0.85))
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(gpui::white());
    let button = if joined {
        button
            .child("Joined")
            .on_click(cx.listener(move |_, _, _, cx| {
                if let Some(channel) = channel {
                    cx.emit(ChatEvent::OpenChannel(channel));
                }
            }))
    } else {
        let url = format!("https://discord.com/invite/{}", invite.code);
        button
            .child("Join")
            .tooltip(tip("Opens the invite in your browser"))
            .on_click(move |_, _, cx| cx.open_url(&url))
    };

    card("YOU'VE BEEN INVITED TO JOIN A SERVER")
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .flex_none()
                        .size(px(50.))
                        .rounded_xl()
                        .overflow_hidden()
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(guild.name.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .text_sm()
                                .text_color(palette.text_muted)
                                .children(count(
                                    palette.online,
                                    invite.approximate_presence_count,
                                    "Online",
                                ))
                                .children(count(
                                    palette.offline,
                                    invite.approximate_member_count,
                                    "Members",
                                )),
                        ),
                )
                .child(button),
        )
        .into_any_element()
}
