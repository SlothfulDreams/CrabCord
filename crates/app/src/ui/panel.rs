//! The right-hand panel listing messages from elsewhere: pinned messages,
//! search results and the mentions inbox.

use crabcord_api::models::Message;
use crabcord_api::{SearchQuery, SearchScope, Snowflake};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use super::chat::format_timestamp;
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
}

pub enum PanelEvent {
    Jump {
        channel: Snowflake,
        message: Snowflake,
    },
    Close,
}

enum State {
    Loading,
    Loaded {
        messages: Vec<Message>,
        total: Option<u32>,
    },
    Failed(String),
}

pub struct MessagePanel {
    session: Entity<Session>,
    kind: PanelKind,
    state: State,
    _load: Option<Task<()>>,
}

impl EventEmitter<PanelEvent> for MessagePanel {}

/// Turns `from:name in:channel has:image words` into a search query.
pub fn parse_search(store: &Store, guild: Option<Snowflake>, input: &str) -> SearchQuery {
    let mut query = SearchQuery::default();
    let mut words = Vec::new();
    for token in input.split_whitespace() {
        if let Some(has) = token.strip_prefix("has:") {
            query.has.push(has.to_owned());
        } else if let Some(name) = token.strip_prefix("from:") {
            let name = name.trim_start_matches('@').to_lowercase();
            let found = store
                .users
                .values()
                .find(|u| u.username.to_lowercase() == name);
            match found {
                Some(user) => query.author_ids.push(user.id),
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
            session,
            kind,
            state: State::Loading,
            _load: None,
        };
        this.load(cx);
        this
    }

    pub fn kind(&self) -> &PanelKind {
        &self.kind
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        let kind = self.kind.clone();
        self.state = State::Loading;
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                match kind {
                    PanelKind::Pins(channel) => {
                        client.pinned_messages(channel).await.map(|m| (m, None))
                    }
                    PanelKind::Mentions => client.recent_mentions(None).await.map(|m| (m, None)),
                    PanelKind::Search { scope, query } => {
                        client.search_messages(scope, &query).await.map(|results| {
                            let total = results.total_results;
                            (
                                results.messages.into_iter().flatten().collect(),
                                Some(total),
                            )
                        })
                    }
                }
            })
            .await;
            this.update(cx, |this, cx| {
                this.state = match result {
                    Ok((messages, total)) => {
                        this.session
                            .update(cx, |session, _| session.store.remember_users(&messages));
                        State::Loaded { messages, total }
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
            PanelKind::Search { query, .. } => match &self.state {
                State::Loaded {
                    total: Some(total), ..
                } => format!("{total} Results"),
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
        let location = store.channels.get(&channel).map(|c| match c.guild_id {
            Some(_) => format!("#{}", c.name.clone().unwrap_or_default()),
            None => store.private_channel_name(c),
        });
        let name_color = guild
            .and_then(|g| store.member_color(g, message.author.id))
            .map(hex)
            .unwrap_or(palette.text);
        let markdown = MarkdownContext {
            store,
            guild,
            id: format!("panel-{id}").into(),
            spoilers_revealed: false,
            on_link: std::rc::Rc::new(|target, _, cx| {
                if let LinkTarget::Url(url) = target {
                    cx.open_url(&url);
                }
            }),
        };
        div()
            .id(ElementId::Name(format!("result-{id}").into()))
            .m_2()
            .p_3()
            .rounded_md()
            .bg(palette.chat)
            .border_1()
            .border_color(palette.divider)
            .cursor_pointer()
            .hover(|s| s.border_color(palette.text_faint))
            .flex()
            .flex_col()
            .gap_1()
            .when_some(location, |s, location| {
                s.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_faint)
                        .child(location),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(avatar(message.author.avatar_url(48), px(24.), None))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(name_color)
                            .child(store.author_name(message)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child(format_timestamp(message.timestamp)),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .child(render_markdown(&message.content, &markdown, cx)),
            )
            .when(!message.attachments.is_empty(), |s| {
                s.child(div().text_xs().text_color(palette.text_muted).child(
                    match message.attachments.len() {
                        1 => "1 attachment".to_owned(),
                        count => format!("{count} attachments"),
                    },
                ))
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(PanelEvent::Jump {
                    channel,
                    message: id,
                })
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
                    PanelKind::Search { .. } => "No results found.",
                })
                .into_any_element(),
            State::Loaded { messages, .. } => div()
                .flex()
                .flex_col()
                .children(messages.iter().map(|m| self.render_result(store, m, cx)))
                .into_any_element(),
        };
        div()
            .flex_none()
            .w(px(360.))
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.sidebar)
            .border_l_1()
            .border_color(palette.rail)
            .child(
                div()
                    .flex_none()
                    .h(px(48.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(palette.rail)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(self.title()))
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
            .child(
                div()
                    .id("panel-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(body),
            )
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
