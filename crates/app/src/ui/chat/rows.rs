//! The rows of the message list: which there are, the dividers between
//! messages, and jumping to one.

use std::collections::HashSet;

use chrono::Local;
use crabcord_api::Snowflake;
use crabcord_api::models::{ChannelType, Message, MessageType};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ChatView;
use crate::theme::palette;
use crate::ui::avatar::avatar;
use crate::ui::image_cache::with_image_cache;

impl ChatView {
    /// Recomputes the row model and updates the list with the smallest splice
    /// so the scroll position survives history loads and new messages.
    pub(super) fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let rows = build_rows(
            self.store(cx),
            self.channel,
            self.unread_after,
            &self.shown_blocked,
        );
        let old = &self.rows;
        if rows == *old {
            self.invalidate_rows(cx);
            return;
        }
        let common_prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let common_suffix = old
            .iter()
            .rev()
            .zip(rows.iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
            .min(old.len() - common_prefix)
            .min(rows.len() - common_prefix);
        let old_range = common_prefix..old.len() - common_suffix;
        let new_count = rows.len() - common_suffix - common_prefix;
        self.list.splice(old_range, new_count);
        self.rows = rows;
        let detached = self
            .store(cx)
            .messages(self.channel)
            .is_some_and(|c| c.has_more_after);
        if self.returning_to_present && !detached {
            self.returning_to_present = false;
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to_end();
        }
        if let Some(target) = self.pending_jump
            && let Some(index) = self.message_row_index(target)
        {
            self.pending_jump = None;
            self.reveal_row(index);
        }
        self.invalidate_rows(cx);
    }

    /// Scrolls a jumped-to message near the top. Unlike
    /// `scroll_to_reveal_item`, this stops the list following its tail, which
    /// would otherwise snap straight back to the newest message.
    fn reveal_row(&self, index: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: index.saturating_sub(1),
            offset_in_item: px(0.),
        });
    }

    fn message_row_index(&self, message: Snowflake) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, Row::Message { id, .. } if *id == message))
    }

    fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = self.render_row_contents(index, window, cx);
        with_image_cache(row, cx)
    }

    fn render_row_contents(
        &mut self,
        index: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(&Row::Message { id, .. }) = self.rows.get(index) {
            self.fetch_invites(id, cx);
        }
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };
        let session = self.session.read(cx);
        let store = &session.store;
        let channel = self.channel;
        match *row {
            Row::Day(date) => day_divider(date).into_any_element(),
            Row::Blocked { first, count } => blocked_row(first, count, cx),
            Row::NewMessages => new_messages_divider().into_any_element(),
            Row::HistoryStart { more } => history_start(store, channel, more).into_any_element(),
            Row::Message { id, grouped } => {
                let Some(message) = store.messages(channel).and_then(|c| c.find(id)) else {
                    return div().into_any_element();
                };
                div()
                    .id(ElementId::Name(format!("message-{id}").into()))
                    .child(self.render_message(store, message, grouped, false, false, cx))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.hovered = Some(id);
                        } else if this.hovered == Some(id) {
                            this.hovered = None;
                        } else {
                            return;
                        }
                        this.invalidate_rows(cx);
                    }))
                    .context_menu(self.message_menu(id, cx))
                    .into_any_element()
            }
            Row::Pending { ref nonce } => {
                let Some(pending) = store
                    .messages(channel)
                    .and_then(|c| c.pending.iter().find(|p| p.nonce == *nonce))
                else {
                    return div().into_any_element();
                };
                self.render_message(store, &pending.message, false, true, pending.failed, cx)
                    .into_any_element()
            }
        }
    }

    /// Scrolls to the first unread message: the NEW divider when it's
    /// loaded, otherwise history around the last message read.
    pub fn jump_to_oldest_unread(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.rows.iter().position(|r| matches!(r, Row::NewMessages)) {
            self.list.scroll_to_reveal_item(ix);
            cx.notify();
        } else if let Some(last_read) = self.unread_after {
            let channel = self.channel;
            self.session
                .update(cx, |s, cx| s.jump_to(channel, last_read, cx));
        }
    }

    pub fn jump_to(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        match self.message_row_index(message) {
            Some(index) => self.reveal_row(index),
            None => {
                self.pending_jump = Some(message);
                self.session
                    .update(cx, |session, cx| session.jump_to(channel, message, cx));
            }
        }
    }
}

/// Consecutive messages from one author within this window are grouped.
const GROUP_WINDOW_SECS: i64 = 7 * 60;

/// Load more history when this close to the top.
pub(super) const LOAD_MORE_THRESHOLD: usize = 10;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Row {
    Day(chrono::NaiveDate),
    /// The red "NEW" line above the first message that arrived unread.
    NewMessages,
    Message {
        id: Snowflake,
        grouped: bool,
    },
    Pending {
        nonce: String,
    },
    /// Consecutive messages from blocked users, collapsed as in Discord.
    /// `first` names the run so it can be shown.
    Blocked {
        first: Snowflake,
        count: usize,
    },
    /// Spacer shown while older history is loading or available.
    HistoryStart {
        more: bool,
    },
}

/// `unread_after` is the last message read before the channel was opened;
/// the "NEW" line goes above the first message after it.
fn build_rows(
    store: &Store,
    channel: Snowflake,
    unread_after: Option<Snowflake>,
    shown_blocked: &HashSet<Snowflake>,
) -> Vec<Row> {
    // Until the first page arrives, show that it's loading rather than an
    // empty channel.
    let Some(cache) = store.messages(channel).filter(|c| c.loaded) else {
        return vec![Row::HistoryStart { more: true }];
    };
    let mut rows = Vec::with_capacity(cache.len() + 8);
    rows.push(Row::HistoryStart {
        more: cache.has_more_before,
    });
    let mut previous: Option<&Message> = None;
    // The first message of the current run from blocked users.
    let mut blocked_run: Option<Snowflake> = None;
    for message in cache.iter() {
        if store.is_blocked(message.author.id) {
            let first = *blocked_run.get_or_insert(message.id);
            if !shown_blocked.contains(&first) {
                match rows.last_mut() {
                    Some(Row::Blocked { first: last, count }) if *last == first => *count += 1,
                    _ => rows.push(Row::Blocked { first, count: 1 }),
                }
                previous = Some(message);
                continue;
            }
        } else {
            blocked_run = None;
        }
        let date = message.timestamp.with_timezone(&Local).date_naive();
        let new_day =
            previous.is_none_or(|p| p.timestamp.with_timezone(&Local).date_naive() != date);
        if new_day && !(previous.is_none() && cache.has_more_before) {
            rows.push(Row::Day(date));
        }
        // Only mark the boundary when the read message above it is loaded.
        let first_unread = unread_after
            .is_some_and(|read| message.id > read && previous.is_some_and(|p| p.id <= read));
        if first_unread {
            rows.push(Row::NewMessages);
        }
        let grouped = !new_day
            && !first_unread
            && previous.is_some_and(|p| {
                p.author.id == message.author.id
                    && p.kind.is_regular()
                    && message.kind != MessageType::Reply
                    && message.interaction_metadata.is_none()
                    && message.kind.is_regular()
                    && (message.timestamp - p.timestamp).num_seconds() < GROUP_WINDOW_SECS
            });
        rows.push(Row::Message {
            id: message.id,
            grouped,
        });
        previous = Some(message);
    }
    if !cache.has_more_after {
        rows.extend(cache.pending.iter().map(|p| Row::Pending {
            nonce: p.nonce.clone(),
        }));
    }
    rows
}

fn day_divider(date: chrono::NaiveDate) -> impl IntoElement {
    let palette = palette();
    // List rows shrink to their content, so the rules need a full-width row.
    div()
        .w_full()
        .pl_4()
        .pr(px(14.))
        .mt_6()
        .mb_2()
        .h(px(1.))
        .flex()
        .items_center()
        .child(div().flex_1().h(px(1.)).bg(palette.divider))
        .child(
            div()
                .px_1()
                .text_xs()
                .line_height(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_muted)
                .child(date.format("%B %-d, %Y").to_string()),
        )
        .child(div().flex_1().h(px(1.)).bg(palette.divider))
}

fn blocked_row(first: Snowflake, count: usize, cx: &mut Context<ChatView>) -> AnyElement {
    let palette = palette();
    let (label, action) = if count == 1 {
        ("1 blocked message".to_owned(), "Show message")
    } else {
        (format!("{count} blocked messages"), "Show messages")
    };
    div()
        .mx_4()
        .my_1()
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(palette.text_muted)
        .child(Icon::new(IconName::CircleX).size_4())
        .child(label)
        .child("—")
        .child(
            div()
                .id(ElementId::Name(format!("show-blocked-{first}").into()))
                .text_color(palette.accent)
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(action)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shown_blocked.insert(first);
                    this.rebuild_rows(cx);
                })),
        )
        .into_any_element()
}

fn new_messages_divider() -> impl IntoElement {
    let palette = palette();
    div()
        .w_full()
        .pl_4()
        .pr(px(14.))
        .mt_6()
        .mb_2()
        .h(px(1.))
        .flex()
        .items_center()
        .child(div().flex_1().h(px(1.)).bg(palette.badge))
        .child(
            div()
                .h(px(13.))
                .pl(px(4.))
                .pr_1()
                .flex()
                .items_center()
                .rounded_r(px(4.))
                .rounded_l(px(2.))
                .bg(palette.badge)
                .text_size(px(10.))
                .line_height(px(9.))
                .font_weight(FontWeight::BOLD)
                .text_color(white())
                .child("NEW"),
        )
}

/// Discord's grey stand-ins for messages not loaded yet: an avatar, a name
/// and a few lines each, one with a picture.
fn placeholder_messages() -> Div {
    // (name width, line widths, a picture)
    const GROUPS: [(f32, &[f32], bool); 4] = [
        (104., &[306.], false),
        (103., &[142.], true),
        (90., &[149., 278., 222.], false),
        (92., &[188., 120.], false),
    ];
    let palette = palette();
    let bar = |width: f32, alpha: f32| {
        div()
            .w(px(width))
            .h(px(16.))
            .rounded_full()
            .bg(palette.strong.opacity(alpha))
    };
    div()
        .w_full()
        .pt_4()
        .flex()
        .flex_col()
        .gap_6()
        .children(GROUPS.iter().map(|(name, lines, picture)| {
            div()
                .pl(px(16.))
                .flex()
                .gap_4()
                .child(
                    div()
                        .flex_none()
                        .size(px(40.))
                        .rounded_full()
                        .bg(palette.strong.opacity(0.06)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(bar(*name, 0.12))
                        .children(lines.iter().map(|w| bar(*w, 0.06)))
                        .when(*picture, |s| {
                            s.child(
                                div()
                                    .mt_1()
                                    .w(px(276.))
                                    .h(px(162.))
                                    .rounded(px(4.))
                                    .bg(palette.strong.opacity(0.035)),
                            )
                        }),
                )
        }))
}

fn history_start(store: &Store, channel: Snowflake, more: bool) -> AnyElement {
    let palette = palette();
    if more {
        return placeholder_messages().into_any_element();
    }
    let target = store.channels.get(&channel);
    let dm_avatar = target
        .filter(|c| c.kind.is_private())
        .map(|c| crate::ui::sidebar::private_channel_avatar(store, c).0);
    let (title, subtitle) = match target {
        Some(c) if c.kind.is_private() => {
            let name = store.private_channel_name(c);
            let subtitle = if c.kind == ChannelType::GroupDm {
                format!("Welcome to the beginning of the {name} group.")
            } else {
                format!("This is the beginning of your direct message history with {name}.")
            };
            (name, subtitle)
        }
        Some(c) => {
            let name = c.name.as_deref().unwrap_or_default();
            (
                format!("Welcome to #{name}!"),
                format!("This is the start of the #{name} channel."),
            )
        }
        None => (String::new(), String::new()),
    };
    // Discord leads a channel's history with its icon in a large circle.
    let channel_mark = target
        .filter(|c| !c.kind.is_private())
        .map(|c| crate::ui::sidebar::channel_icon_in(store, c));
    div()
        .px_4()
        .pt_16()
        .pb_4()
        .flex()
        .flex_col()
        .gap_2()
        .when_some(dm_avatar, |s, url| {
            s.child(div().mb_2().child(avatar(url, px(80.), None)))
        })
        .when_some(channel_mark, |s, icon| {
            s.child(
                div()
                    .mb_2()
                    .size(px(68.))
                    .rounded_full()
                    .bg(palette.chip_strong)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).size_10().text_color(palette.strong)),
            )
        })
        .child(
            div()
                .text_3xl()
                .line_height(px(40.))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.strong)
                .child(title),
        )
        .child(div().text_color(palette.text_muted).child(subtitle))
        .into_any_element()
}

/// The message rows as their own cached view, so redraws of the header,
/// composer or typing line don't rebuild every visible message. The chat
/// keeps the rows' state and notifies this view whenever it changes.
pub struct MessageList {
    pub(super) chat: WeakEntity<ChatView>,
    pub(super) list: ListState,
    pub(super) autoscroll: Option<Autoscroll>,
}

/// Middle-click autoscroll, as Chromium (so Discord) does it: press the
/// middle button and move away from that point to scroll, faster the
/// further away. Letting go after moving stops it; a click without moving
/// leaves it on until the next click.
pub(super) struct Autoscroll {
    origin: Point<Pixels>,
    pointer: Point<Pixels>,
    held: bool,
    _ticks: Task<()>,
}

/// Chromium's dead zone around the click, per axis.
const DEAD_ZONE: f32 = 15.0;

/// Chromium's speed for the pointer `distance` from the click, in pixels a
/// second: |d|^2.2 × 0.008, none inside the dead zone.
fn autoscroll_speed(distance: f32) -> f32 {
    if distance.abs() <= DEAD_ZONE {
        0.0
    } else {
        distance.signum() * distance.abs().powf(2.2) * 0.008
    }
}

impl MessageList {
    fn start_autoscroll(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        const FRAME: std::time::Duration = std::time::Duration::from_millis(16);
        let ticks = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let going = this.update(cx, |this, cx| {
                    let Some(scroll) = &this.autoscroll else {
                        return false;
                    };
                    let speed = autoscroll_speed(f32::from(scroll.pointer.y - scroll.origin.y));
                    if speed != 0.0 {
                        // In pixels from the top, as the scrollbar works:
                        // `scroll_by` measures from the list's "at the end"
                        // marker, past the real bottom, and so never leaves it.
                        let max = this.list.max_offset_for_scrollbar().y;
                        let top = (-this.list.scroll_px_offset_for_scrollbar().y).min(max);
                        let next = (top + px(speed * FRAME.as_secs_f32())).clamp(px(0.), max);
                        this.list.set_offset_from_scrollbar(point(px(0.), -next));
                        cx.notify();
                    }
                    true
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        });
        self.autoscroll = Some(Autoscroll {
            origin: at,
            pointer: at,
            held: false,
            _ticks: ticks,
        });
        cx.notify();
    }
}

impl Render for MessageList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = self.chat.clone();
        let scrolling = self.autoscroll.is_some();
        div()
            .size_full()
            .when(scrolling, |s| s.cursor(CursorStyle::ResizeUpDown))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.autoscroll.take().is_none() {
                        this.start_autoscroll(event.position, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    // Let go after moving: it stops. A plain click keeps it on.
                    if this.autoscroll.as_ref().is_some_and(|s| s.held) {
                        this.autoscroll = None;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                if let Some(scroll) = this.autoscroll.as_mut() {
                    scroll.pointer = event.position;
                    let moved = scroll.pointer - scroll.origin;
                    if event.pressed_button == Some(MouseButton::Middle)
                        && (f32::from(moved.x).abs() > DEAD_ZONE
                            || f32::from(moved.y).abs() > DEAD_ZONE)
                    {
                        scroll.held = true;
                    }
                }
            }))
            // The click that ends a toggled autoscroll does nothing else:
            // caught before the messages under it see it.
            .when(scrolling, |s| {
                s.capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.button != MouseButton::Middle {
                        this.autoscroll = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
            })
            .child(
                list(self.list.clone(), move |index, window, cx| {
                    chat.update(cx, |chat, cx| chat.render_row(index, window, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full()
                .pb_2(),
            )
    }
}

#[cfg(test)]
mod autoscroll_tests {
    use super::autoscroll_speed;

    #[test]
    fn autoscroll_speed_follows_chromium() {
        assert_eq!(autoscroll_speed(15.0), 0.0);
        assert_eq!(autoscroll_speed(-10.0), 0.0);
        assert!((autoscroll_speed(100.0) - 201.0).abs() < 1.0);
        assert!(autoscroll_speed(-300.0) < -2000.0);
    }
}
