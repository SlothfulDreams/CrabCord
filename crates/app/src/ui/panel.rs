//! The right-hand panel listing messages from elsewhere: pinned messages,
//! search results and the mentions inbox.

use crabcord_api::models::{Attachment, Message};
use crabcord_api::{SearchQuery, SearchScope, Snowflake};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use super::chat::message::poll::render_poll;
use super::chat::{format_timestamp, image_tile, render_forward};
use super::format_count;
use super::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::session::{Session, on_tokio};
use crate::theme::{hex, palette};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelKind {
    Pins(Snowflake),
    Search {
        scope: SearchScope,
        query: SearchQuery,
    },
    Mentions,
    /// Messages saved for later.
    Saved,
}

pub enum PanelEvent {
    Jump {
        channel: Snowflake,
        message: Snowflake,
    },
    /// Show another list in its place: the inbox's tabs.
    Show(PanelKind),
    Close,
}

/// How wide the pins and inbox popouts are, as Discord draws them.
pub const PINS_WIDTH: f32 = 420.;
pub const INBOX_WIDTH: f32 = 560.;
pub const POPOUT_HEIGHT: f32 = 640.;
/// Search results take this much beside the chat.
pub const SEARCH_WIDTH: f32 = 418.;

enum State {
    Loading,
    Loaded {
        messages: Vec<Message>,
        total: Option<u32>,
        /// Whether another page can be requested.
        more: bool,
        loading_more: bool,
    },
    Failed(String),
}

/// A page of results, the total count search reports, whether there's
/// another page, and for saved messages, the next page's cursor and every
/// saved message's channel and ID.
type Page = (
    Vec<Message>,
    Option<u32>,
    bool,
    Option<(Option<String>, Vec<(Snowflake, Snowflake)>)>,
);

/// Results per page for search and mentions.
const PAGE_SIZE: usize = 25;

pub struct MessagePanel {
    session: Entity<Session>,
    kind: PanelKind,
    state: State,
    /// Where the next page of saved messages starts.
    saved_cursor: Option<String>,
    _load: Option<Task<()>>,
    /// Redraws with the session: names, members and threads change under it.
    _session: Subscription,
}

impl EventEmitter<PanelEvent> for MessagePanel {}

/// Turns `from:name in:channel has:image words` into a search query.
pub fn parse_search(store: &Store, guild: Option<Snowflake>, input: &str) -> SearchQuery {
    let mut query = SearchQuery::default();
    let mut words = Vec::new();
    for token in input.split_whitespace() {
        let user_named = |name: &str| {
            let name = name.trim_start_matches('@').to_lowercase();
            store
                .users
                .values()
                .find(|u| u.username.to_lowercase() == name)
                .map(|u| u.id)
        };
        if let Some(has) = token.strip_prefix("has:") {
            query.has.push(has.to_owned());
        } else if let Some(name) = token.strip_prefix("from:") {
            match user_named(name) {
                Some(user) => query.author_ids.push(user),
                None => words.push(token),
            }
        } else if let Some(name) = token.strip_prefix("mentions:") {
            match user_named(name) {
                Some(user) => query.mentions.push(user),
                None => words.push(token),
            }
        } else if let Some(name) = token.strip_prefix("in:") {
            let name = name.trim_start_matches('#');
            let found = guild.and_then(|g| store.guilds.get(&g)).and_then(|g| {
                g.channels
                    .iter()
                    .find(|c| store.channels.get(c).and_then(|c| c.name.as_deref()) == Some(name))
            });
            match found {
                Some(channel) => query.channel_ids.push(*channel),
                None => words.push(token),
            }
        } else {
            words.push(token);
        }
    }
    query.content = words.join(" ");
    query
}

impl MessagePanel {
    pub fn new(session: Entity<Session>, kind: PanelKind, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            _session: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            kind,
            state: State::Loading,
            saved_cursor: None,
            _load: None,
        };
        this.load(cx);
        this
    }

    /// Pins and the inbox pop out under their buttons; search results sit
    /// beside the chat.
    pub fn is_popout(&self) -> bool {
        !matches!(self.kind, PanelKind::Search { .. })
    }

    pub fn kind(&self) -> &PanelKind {
        &self.kind
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.state = State::Loading;
        self.fetch(Vec::new(), cx);
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        let State::Loaded {
            messages,
            loading_more,
            ..
        } = &mut self.state
        else {
            return;
        };
        if *loading_more {
            return;
        }
        *loading_more = true;
        let loaded = messages.clone();
        self.fetch(loaded, cx);
    }

    /// Requests the page after `loaded` and appends it.
    fn fetch(&mut self, loaded: Vec<Message>, cx: &mut Context<Self>) {
        if let PanelKind::Pins(channel) = self.kind
            && let Some(pins) = self.session.read(cx).cached_pins(channel)
        {
            self.state = State::Loaded {
                messages: pins,
                total: None,
                more: false,
                loading_more: false,
            };
            cx.notify();
            return;
        }
        let client = self.session.read(cx).client.clone();
        let kind = self.kind.clone();
        let offset = loaded.len();
        let before = loaded.last().map(|m| m.id);
        let cursor = self.saved_cursor.clone().filter(|_| !loaded.is_empty());
        self._load = Some(cx.spawn(async move |this, cx| {
            let result: crabcord_api::Result<Page> = on_tokio(async move {
                match kind {
                    PanelKind::Pins(channel) => client
                        .pinned_messages(channel)
                        .await
                        .map(|m| (m, None, false, None)),
                    PanelKind::Mentions => client.recent_mentions(before).await.map(|m| {
                        let full = m.len() == PAGE_SIZE;
                        (m, None, full, None)
                    }),
                    PanelKind::Saved => {
                        client.saved_messages(cursor.as_deref()).await.map(|page| {
                            let more = page.has_more;
                            (
                                page.messages,
                                None,
                                more,
                                Some((page.next_before, page.saved)),
                            )
                        })
                    }
                    PanelKind::Search { scope, mut query } => {
                        query.offset = offset as u32;
                        client.search_messages(scope, &query).await.map(|results| {
                            let total = results.total_results;
                            let page: Vec<Message> =
                                results.messages.into_iter().flatten().collect();
                            let more = !page.is_empty() && offset + page.len() < total as usize;
                            (page, Some(total), more, None)
                        })
                    }
                }
            })
            .await;
            this.update(cx, |this, cx| {
                // A failed extra page leaves the loaded ones, retryable.
                if let (Err(err), State::Loaded { loading_more, .. }) = (&result, &mut this.state) {
                    tracing::warn!("loading more results failed: {err}");
                    *loading_more = false;
                    cx.notify();
                    return;
                }
                this.state = match result {
                    Ok((page, total, more, saved)) => {
                        if let Some((cursor, ids)) = saved {
                            this.saved_cursor = cursor;
                            this.session.update(cx, |session, _| {
                                let known = &mut session.store.saved_messages;
                                known.extend(ids.into_iter().map(|(_, message)| message));
                            });
                        }
                        let pins = match this.kind {
                            PanelKind::Pins(channel) => Some(channel),
                            _ => None,
                        };
                        this.session.update(cx, |session, _| {
                            session.store.remember_users(&page);
                            if let Some(channel) = pins {
                                session.remember_pins(channel, page.clone());
                            }
                        });
                        let mut messages = loaded;
                        messages.extend(page);
                        State::Loaded {
                            messages,
                            total,
                            more,
                            loading_more: false,
                        }
                    }
                    Err(err) => State::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn title(&self) -> String {
        match &self.kind {
            PanelKind::Pins(_) => "Pinned Messages".to_owned(),
            PanelKind::Mentions => "Mentions".to_owned(),
            PanelKind::Saved => "Saved Messages".to_owned(),
            PanelKind::Search { query, .. } => match &self.state {
                // Discord can count hits it then doesn't return.
                State::Loaded { messages, .. } if messages.is_empty() => "No Results".to_owned(),
                State::Loaded { total: Some(1), .. } => "1 Result".to_owned(),
                State::Loaded {
                    total: Some(total), ..
                } => format!("{} Results", format_count(u64::from(*total))),
                _ => format!("Searching “{}”", query.content),
            },
        }
    }

    fn render_result(
        &self,
        store: &Store,
        message: &Message,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let channel = message.channel_id;
        let id = message.id;
        let guild = message
            .guild_id
            .or_else(|| store.channels.get(&channel).and_then(|c| c.guild_id));
        // The inbox and saved list span servers, so they name the server too.
        let show_guild = matches!(self.kind, PanelKind::Mentions | PanelKind::Saved);
        let saved = self.kind == PanelKind::Saved;
        // Pins all come from the open channel, so they don't repeat it, and
        // search results come under a heading for theirs.
        let pinned = matches!(self.kind, PanelKind::Pins(_) | PanelKind::Search { .. });
        let location = store
            .channels
            .get(&channel)
            .filter(|_| !pinned)
            .map(|c| match c.guild_id {
                Some(guild) => {
                    let name = format!("#{}", c.name.as_deref().unwrap_or_default());
                    match store.guilds.get(&guild).filter(|_| show_guild) {
                        Some(guild) => format!("{name} • {}", guild.properties.name),
                        None => name,
                    }
                }
                None => store.private_channel_name(c),
            });
        let name_color = guild
            .filter(|_| crate::settings::role_colors())
            .and_then(|g| store.member_color(g, message.author.id))
            .map_or(palette.text, hex);
        let pictures: Vec<&Attachment> = message
            .attachments
            .iter()
            .filter(|a| a.is_image() && !a.is_spoiler())
            .collect();
        let other_files = message.attachments.len() - pictures.len();
        let markdown = MarkdownContext {
            store,
            guild,
            id: format!("panel-{id}").into(),
            spoilers_revealed: false,
            on_link: std::rc::Rc::new(|target, window, cx| match target {
                LinkTarget::Url(url) => cx.open_url(&url),
                LinkTarget::MaskedUrl(url) => super::links::open_masked(url, window, cx),
                _ => {}
            }),
        };
        div()
            .id(ElementId::Name(format!("result-{id}").into()))
            .relative()
            .mb_2()
            .mr_1()
            .rounded(px(8.))
            .bg(palette.card)
            .border_1()
            .border_color(palette.chip)
            .cursor_pointer()
            .hover(|s| s.border_color(palette.text_faint.opacity(0.4)))
            .pl(px(72.))
            .pr_4()
            .py_4()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().absolute().left_4().top(px(18.)).child(avatar(
                message.author.avatar_url(80),
                px(40.),
                None,
            )))
            .when_some(location, |s, location| {
                s.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_faint)
                        .child(location),
                )
            })
            .when(saved, |s| {
                let session = self.session.clone();
                s.child(
                    Button::new(SharedString::from(format!("unsave-{id}")))
                        .xsmall()
                        .ghost()
                        .label("Remove")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            session.update(cx, |s, cx| s.set_saved(channel, id, false, cx));
                            if let State::Loaded { messages, .. } = &mut this.state {
                                messages.retain(|m| m.id != id);
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .line_height(px(22.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(name_color)
                            .child(store.author_name(message)),
                    )
                    .children(super::guild_tag(&message.author))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_faint)
                            .child(format_timestamp(message.timestamp)),
                    ),
            )
            .child(div().line_height(px(22.)).child(render_markdown(
                &message.content,
                &markdown,
                cx,
            )))
            .children(
                message
                    .message_snapshots
                    .iter()
                    .map(|snapshot| render_forward(&snapshot.message, &markdown, cx)),
            )
            .children(
                message
                    .poll
                    .as_ref()
                    .and_then(|poll| render_poll(poll, None)),
            )
            // Pictures show as thumbnails; anything else is counted.
            .when(!pictures.is_empty(), |s| {
                s.child(
                    div().flex().flex_wrap().gap_1().children(
                        pictures
                            .iter()
                            .take(4)
                            .map(|a| image_tile(a, (314, 300), false)),
                    ),
                )
            })
            .when(other_files > 0, |s| {
                s.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(match other_files {
                            1 => "1 attachment".to_owned(),
                            count => format!("{count} attachments"),
                        }),
                )
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(PanelEvent::Jump {
                    channel,
                    message: id,
                });
            }))
    }
}

impl Render for MessagePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let body: AnyElement = match &self.state {
            State::Loading => div()
                .p_4()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element(),
            State::Failed(err) => div()
                .p_4()
                .text_color(palette.danger)
                .child(err.clone())
                .into_any_element(),
            State::Loaded { messages, .. } if messages.is_empty() => div()
                .p_4()
                .text_color(palette.text_muted)
                .child(match self.kind {
                    PanelKind::Pins(_) => "This channel doesn't have any pinned messages… yet.",
                    PanelKind::Mentions => "You're all caught up!",
                    PanelKind::Saved => "Messages you save show up here.",
                    PanelKind::Search { .. } => "No results found.",
                })
                .into_any_element(),
            State::Loaded {
                messages,
                more,
                loading_more,
                ..
            } => div()
                .flex()
                .flex_col()
                .children({
                    // Search results come grouped under their channel, as
                    // in Discord.
                    let search = matches!(self.kind, PanelKind::Search { .. });
                    let mut last = None;
                    let mut rows: Vec<AnyElement> = Vec::new();
                    for message in messages {
                        if search && last != Some(message.channel_id) {
                            last = Some(message.channel_id);
                            if let Some(channel) = store.channels.get(&message.channel_id) {
                                rows.push(
                                    div()
                                        .pt_2()
                                        .pb_2()
                                        .pr_3()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.strong)
                                        .child(
                                            Icon::new(super::sidebar::channel_icon(channel.kind))
                                                .size_5()
                                                .text_color(palette.text_faint),
                                        )
                                        .child(channel.name.clone().unwrap_or_default())
                                        .into_any_element(),
                                );
                            }
                        }
                        rows.push(self.render_result(store, message, cx).into_any_element());
                    }
                    rows
                })
                .when(*more, |s| {
                    s.child(
                        div()
                            .id("load-more")
                            .m_2()
                            .p_2()
                            .rounded_md()
                            .flex()
                            .justify_center()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .bg(palette.hover)
                            .when(!*loading_more, |s| {
                                s.cursor_pointer()
                                    .hover(|s| s.text_color(palette.text))
                                    .on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))
                            })
                            .child(if *loading_more {
                                "Loading…"
                            } else {
                                "Load more"
                            }),
                    )
                })
                .into_any_element(),
        };
        let body = div()
            .id("panel-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt_2()
            .pl_2()
            .child(body);
        if self.is_popout() {
            let inbox = !matches!(self.kind, PanelKind::Pins(_));
            let tab = |id: &'static str, label: &'static str, kind: PanelKind| {
                let selected = self.kind == kind;
                div()
                    .id(id)
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_b_2()
                    .border_color(if selected {
                        palette.strong
                    } else {
                        transparent_black()
                    })
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if selected {
                        palette.strong
                    } else {
                        palette.text_subtle
                    })
                    .hover(|s| s.text_color(palette.strong))
                    .child(label)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(PanelEvent::Show(kind.clone()));
                    }))
            };
            return div()
                .id("message-popout")
                .w(px(if inbox { INBOX_WIDTH } else { PINS_WIDTH }))
                .h(px(POPOUT_HEIGHT))
                .rounded(px(8.))
                .bg(palette.input)
                .shadow_lg()
                .overflow_hidden()
                .flex()
                .flex_col()
                .occlude()
                .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Close)))
                .child(
                    div()
                        .flex_none()
                        .p_4()
                        .when(inbox, |s| s.pb_0())
                        .border_b_1()
                        .border_color(palette.chip)
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(if inbox {
                                        IconName::Inbox
                                    } else {
                                        IconName::Pin
                                    })
                                    .size_6()
                                    .text_color(palette.text_subtle),
                                )
                                .child(
                                    div()
                                        .text_xl()
                                        .line_height(px(24.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.strong)
                                        .child(if inbox { "Inbox" } else { "Pinned Messages" }),
                                ),
                        )
                        .when(inbox, |s| {
                            s.child(
                                div()
                                    .h(px(38.))
                                    .flex()
                                    .child(tab("inbox-mentions", "Mentions", PanelKind::Mentions))
                                    .child(tab("inbox-bookmarks", "Bookmarks", PanelKind::Saved)),
                            )
                        }),
                )
                .child(body)
                .into_any_element();
        }
        div()
            .flex_none()
            .w(px(SEARCH_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.chat_bg)
            .child(
                div()
                    .flex_none()
                    .h(px(49.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.strong)
                            .child(self.title()),
                    )
                    .child(
                        div()
                            .id("close-panel")
                            .cursor_pointer()
                            .text_color(palette.text_muted)
                            .hover(|s| s.text_color(palette.text))
                            .child(Icon::new(IconName::X).size_5())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Close))),
                    ),
            )
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::parse_search;
    use crabcord_store::Store;

    #[test]
    fn parses_filters() {
        let store = Store::new();
        let query = parse_search(&store, None, "has:image hello from:nobody world");
        assert_eq!(query.has, vec!["image".to_owned()]);
        // Unknown users stay part of the text.
        assert_eq!(query.content, "hello from:nobody world");
        assert!(query.author_ids.is_empty());
    }
}
