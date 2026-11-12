//! Forum and media channels: a list of posts, each one a thread.

use std::collections::HashMap;

use crabcord_api::models::{Channel, Message};
use crabcord_api::{Permissions, Snowflake};
use crabcord_gateway::Event;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::chat::format_timestamp;
use crate::session::{Session, on_tokio};
use crate::theme::palette;

/// Channel flag: posts must carry a tag.
const REQUIRE_TAG: u64 = 1 << 4;
/// Discord allows at most five tags on a post.
const MAX_TAGS: usize = 5;

pub enum ForumEvent {
    OpenThread(Snowflake),
}

pub struct ForumView {
    session: Entity<Session>,
    forum: Snowflake,
    posts: Vec<Snowflake>,
    first_messages: HashMap<Snowflake, Message>,
    has_more: bool,
    loading: bool,
    error: Option<String>,
    composing: bool,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    /// Tags picked for the new post.
    tags: Vec<Snowflake>,
    posting: bool,
    /// Kept so returning from a post lands where the list was left.
    scroll: ScrollHandle,
    _load: Option<Task<()>>,
    /// Redraws with the session: names, members and threads change under it.
    _session: Subscription,
}

impl EventEmitter<ForumEvent> for ForumView {}

impl ForumView {
    pub fn new(
        session: Entity<Session>,
        forum: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Post title"));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Type a message…")
        });
        let mut this = Self {
            _session: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            forum,
            posts: Vec::new(),
            first_messages: HashMap::new(),
            has_more: false,
            loading: false,
            error: None,
            composing: false,
            title,
            body,
            tags: Vec::new(),
            posting: false,
            scroll: ScrollHandle::new(),
            _load: None,
        };
        this.load_more(cx);
        this
    }

    pub fn channel(&self) -> Snowflake {
        self.forum
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        let client = self.session.read(cx).client.clone();
        let forum = self.forum;
        let offset = self.posts.len() as u32;
        self._load = Some(cx.spawn(async move |this, cx| {
            let result =
                on_tokio(async move { client.search_threads(forum, false, offset).await }).await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(page) => {
                        this.has_more = page.has_more;
                        this.session.update(cx, |session, _| {
                            session.store.remember_users(&page.first_messages);
                        });
                        for message in page.first_messages {
                            this.first_messages.insert(message.channel_id, message);
                        }
                        let threads: Vec<Channel> = page.threads;
                        this.session.update(cx, |session, cx| {
                            for thread in &threads {
                                // Threads we haven't joined aren't in READY.
                                if !session.store.channels.contains_key(&thread.id) {
                                    session
                                        .store
                                        .apply(Event::ThreadCreate(Box::new(thread.clone())));
                                }
                            }
                            cx.notify();
                        });
                        for thread in threads {
                            if !this.posts.contains(&thread.id) {
                                this.posts.push(thread.id);
                            }
                        }
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn submit_post(&mut self, cx: &mut Context<Self>) {
        let name = self.title.read(cx).value().trim().to_owned();
        let content = self.body.read(cx).value().trim().to_owned();
        if name.is_empty() || content.is_empty() || self.posting || self.missing_tag(cx) {
            return;
        }
        self.posting = true;
        let client = self.session.read(cx).client.clone();
        let forum = self.forum;
        let tags = self.tags.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                client
                    .create_forum_post(forum, &name, &content, &tags)
                    .await
            })
            .await;
            this.update(cx, |this, cx| {
                this.posting = false;
                match result {
                    Ok(thread) => {
                        this.composing = false;
                        this.tags.clear();
                        let id = thread.id;
                        this.session.update(cx, |session, _| {
                            session.store.apply(Event::ThreadCreate(Box::new(thread)));
                        });
                        this.posts.insert(0, id);
                        cx.emit(ForumEvent::OpenThread(id));
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The forum requires a tag and none is picked.
    fn missing_tag(&self, cx: &App) -> bool {
        let store = &self.session.read(cx).store;
        let required = store
            .channels
            .get(&self.forum)
            .is_some_and(|f| f.flags & REQUIRE_TAG != 0);
        required && self.tags.is_empty()
    }

    /// Tags the user may apply to a new post, as toggleable chips. Moderated
    /// tags need Manage Threads.
    fn tag_picker(&self, forum: &Channel, cx: &Context<Self>) -> Option<impl IntoElement> {
        let palette = palette();
        let moderator = self
            .session
            .read(cx)
            .store
            .permissions_in(self.forum)
            .contains(Permissions::MANAGE_THREADS);
        let chips: Vec<_> = forum
            .available_tags
            .iter()
            .filter(|tag| moderator || !tag.moderated)
            .map(|tag| {
                let id = tag.id;
                let picked = self.tags.contains(&id);
                let label = match &tag.emoji_name {
                    Some(emoji) => format!("{emoji} {}", tag.name),
                    None => tag.name.clone(),
                };
                div()
                    .id(ElementId::Integer(id.0))
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .border_1()
                    .border_color(if picked {
                        palette.accent
                    } else {
                        palette.divider
                    })
                    .when(picked, |s| s.bg(palette.input))
                    .hover(|s| s.bg(palette.hover))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(index) = this.tags.iter().position(|t| *t == id) {
                            this.tags.remove(index);
                        } else if this.tags.len() < MAX_TAGS {
                            this.tags.push(id);
                        }
                        cx.notify();
                    }))
            })
            .collect();
        (!chips.is_empty()).then(|| div().flex().flex_wrap().gap_1().children(chips))
    }

    fn render_post(
        &self,
        thread: &Channel,
        forum: Option<&Channel>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let id = thread.id;
        let first = self.first_messages.get(&id);
        let guild = thread.guild_id;
        let author = match first {
            Some(message) => store.author_name(message),
            None => thread
                .owner_id
                .map(|owner| store.display_name(guild, owner))
                .unwrap_or_default(),
        };
        let preview: String = first
            .map(|m| {
                crabcord_markdown::plain_text(&m.content)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(200)
                    .collect()
            })
            .unwrap_or_default();
        let tags: Vec<String> = thread
            .applied_tags
            .iter()
            .filter_map(|tag| forum?.available_tags.iter().find(|t| t.id == *tag))
            .map(|t| match &t.emoji_name {
                Some(emoji) => format!("{emoji} {}", t.name),
                None => t.name.clone(),
            })
            .collect();
        let last_activity = thread.last_message_id.unwrap_or(id).created_at();
        let replies = thread.message_count.unwrap_or(0);
        let unread = store.is_unread(id);
        let thumbnail = first
            .and_then(|m| {
                m.attachments
                    .iter()
                    .find(|a| a.is_image() && !a.is_spoiler())
            })
            .map(|a| crabcord_api::cdn::resized(&a.proxy_url, 96, 96));

        div()
            .id(ElementId::Integer(id.0))
            .mx_4()
            .my_1()
            .p_4()
            .rounded_lg()
            .bg(palette.sidebar)
            .cursor_pointer()
            .hover(|s| s.bg(palette.hover))
            .flex()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(!tags.is_empty(), |s| {
                        s.child(div().flex().gap_1().children(tags.into_iter().map(|tag| {
                            div()
                                .px_1p5()
                                .rounded_md()
                                .bg(palette.input)
                                .text_xs()
                                .child(tag)
                        })))
                    })
                    .child(
                        div()
                            .text_lg()
                            .font_weight(if unread {
                                FontWeight::BOLD
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .child(thread.name.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(if author.is_empty() {
                                preview
                            } else {
                                format!("{author}: {preview}")
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(Icon::new(IconName::MessageCircle).size_4())
                                    .child(replies.to_string()),
                            )
                            .child(format_timestamp(last_activity)),
                    ),
            )
            .when_some(thumbnail, |s, url| {
                s.child(img(url).size(px(96.)).rounded_md())
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ForumEvent::OpenThread(id))))
    }
}

impl Render for ForumView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let forum = store.channels.get(&self.forum);
        let name = forum.and_then(|f| f.name.clone()).unwrap_or_default();
        let guidelines = forum.and_then(|f| f.topic.clone());

        let header = div()
            .flex_none()
            .h(px(48.))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(palette.rail)
            .child(
                Icon::new(IconName::MessagesSquare)
                    .size_5()
                    .text_color(palette.text_faint),
            )
            .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(name))
            .child(
                Button::new("new-post")
                    .primary()
                    .label("New Post")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.composing = !this.composing;
                        cx.notify();
                    })),
            );

        let missing_tag = self.missing_tag(cx);
        let composer = self.composing.then(|| {
            div()
                .m_4()
                .p_4()
                .rounded_lg()
                .bg(palette.sidebar)
                .flex()
                .flex_col()
                .gap_2()
                .child(Input::new(&self.title))
                .child(Textarea::new(&self.body))
                .children(forum.and_then(|forum| self.tag_picker(forum, cx)))
                .child(
                    div().flex().justify_end().child(
                        Button::new("submit-post")
                            .primary()
                            .label("Post")
                            .loading(self.posting)
                            .disabled(self.posting || missing_tag)
                            .when(missing_tag, |b| b.tooltip("Pick a tag to post here"))
                            .on_click(cx.listener(|this, _, _, cx| this.submit_post(cx))),
                    ),
                )
        });

        let posts: Vec<_> = self
            .posts
            .iter()
            .filter_map(|id| store.channels.get(id))
            .map(|thread| self.render_post(thread, forum, cx).into_any_element())
            .collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat)
            .child(header)
            .child(
                div()
                    .id("forum-posts")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pb_4()
                    .children(composer)
                    .when_some(guidelines, |s, text| {
                        s.child(
                            div()
                                .mx_4()
                                .mt_4()
                                .mb_2()
                                .p_3()
                                .rounded_md()
                                .border_1()
                                .border_color(palette.divider)
                                .text_sm()
                                .text_color(palette.text_muted)
                                .child(text),
                        )
                    })
                    .children(posts)
                    .children(
                        self.error
                            .clone()
                            .map(|e| div().p_4().text_color(palette.danger).child(e)),
                    )
                    .when(self.loading, |s| {
                        s.child(
                            div()
                                .p_4()
                                .text_color(palette.text_muted)
                                .child("Loading posts…"),
                        )
                    })
                    .when(self.has_more && !self.loading, |s| {
                        s.child(
                            div().p_4().flex().justify_center().child(
                                Button::new("load-more")
                                    .ghost()
                                    .label("Load more")
                                    .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                            ),
                        )
                    }),
            )
    }
}
