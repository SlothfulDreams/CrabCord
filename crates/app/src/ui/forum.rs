//! Forum and media channels: a list of posts, each one a thread.

use std::collections::HashMap;

use crabcord_api::models::{Channel, Message};
use crabcord_api::{Permissions, Snowflake};
use crabcord_gateway::Event;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, on_tokio};
use crate::theme::{hex, palette};

/// Channel flag: posts must carry a tag.
const REQUIRE_TAG: u64 = 1 << 4;
/// Discord allows at most five tags on a post.
const MAX_TAGS: usize = 5;

/// A post pinned to the top of its forum.
const PINNED: u64 = 1 << 1;

/// "1m ago", "3h ago", "4d ago", ">30d ago", as Discord dates posts.
fn relative_time(at: chrono::DateTime<chrono::Utc>) -> String {
    let ago = chrono::Utc::now() - at;
    match ago.num_minutes() {
        m if m < 1 => "now".to_owned(),
        m if m < 60 => format!("{m}m ago"),
        _ if ago.num_hours() < 24 => format!("{}h ago", ago.num_hours()),
        _ if ago.num_days() <= 30 => format!("{}d ago", ago.num_days()),
        _ => ">30d ago".to_owned(),
    }
}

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
    /// Narrows the list to posts whose title has this, and to the tags
    /// picked in the filter row.
    search: Entity<InputState>,
    filter_tags: Vec<Snowflake>,
    /// The filter row shows three tags until "All" opens the rest.
    all_tags: bool,
    /// Newest posts first rather than the most recently active.
    by_creation: bool,
    _search: Subscription,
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let search_changed = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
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
            search,
            filter_tags: Vec::new(),
            all_tags: false,
            by_creation: false,
            _search: search_changed,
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
                        for thread in &page.threads {
                            if !this.posts.contains(&thread.id) {
                                this.posts.push(thread.id);
                            }
                        }
                        this.session.update(cx, |session, cx| {
                            for thread in page.threads {
                                // Threads we haven't joined aren't in READY.
                                if !session.store.channels.contains_key(&thread.id) {
                                    session.store.apply(Event::ThreadCreate(Box::new(thread)));
                                }
                            }
                            cx.notify();
                        });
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
        let author_id = first.map(|m| m.author.id).or(thread.owner_id);
        let author = match first {
            Some(message) => store.author_name(message),
            None => thread
                .owner_id
                .map_or_default(|owner| store.display_name(guild, owner)),
        };
        let author_color = guild
            .zip(author_id)
            .and_then(|(g, a)| store.member_color(g, a))
            .map_or(palette.strong, hex);
        let preview: String = first.map_or_default(|m| {
            crabcord_markdown::plain_text(&m.content)
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect()
        });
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
        let pinned = thread.flags & PINNED != 0;
        let reaction = first
            .and_then(|m| m.reactions.first())
            .map(|r| (r.emoji.clone(), r.count));
        let thumbnail = first
            .and_then(|m| {
                m.attachments
                    .iter()
                    .find(|a| a.is_image() && !a.is_spoiler())
            })
            .map(|a| crabcord_api::cdn::resized(&a.proxy_url, 144, 144));
        let pill = |text: String| {
            div()
                .h_6()
                .px_2()
                .rounded_full()
                .bg(palette.chip)
                .flex()
                .items_center()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .child(text)
        };

        div()
            .id(ElementId::Integer(id.0))
            .mx_4()
            .mb_4()
            .p(px(11.))
            .rounded(px(12.))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.chip)
            .cursor_pointer()
            .hover(|s| s.bg(palette.input))
            .flex()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(pinned || !tags.is_empty(), |s| {
                        s.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .when(pinned, |s| {
                                    s.child(
                                        div()
                                            .size(px(22.))
                                            .rounded_full()
                                            .bg(palette.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(white())
                                            .child(Icon::new(IconName::Pin).size_4()),
                                    )
                                })
                                .children(tags.into_iter().map(pill)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_xl()
                                    .line_height(px(24.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_clamp(2)
                                    .text_color(if unread {
                                        palette.strong
                                    } else {
                                        palette.text_muted
                                    })
                                    .child(thread.name.clone().unwrap_or_default()),
                            )
                            .when(unread, |s| {
                                s.child(
                                    div()
                                        .flex_none()
                                        .h_4()
                                        .px_1()
                                        .rounded(px(4.))
                                        .bg(palette.accent)
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(white())
                                        .child("NEW"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(!author.is_empty(), |s| {
                                s.child(
                                    div()
                                        .flex_none()
                                        .text_color(author_color)
                                        .child(format!("{author}:")),
                                )
                            })
                            .child(
                                div()
                                    .ml_1()
                                    .truncate()
                                    .text_color(palette.text_muted)
                                    .child(preview),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(palette.text)
                            .children(reaction.map(|(emoji, count)| {
                                div()
                                    .h_7()
                                    .px_2()
                                    .rounded(px(8.))
                                    .bg(palette.chip)
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(match emoji.id {
                                        Some(id) => img(crabcord_api::cdn::emoji(id, false, 48))
                                            .size_4()
                                            .into_any_element(),
                                        None => div()
                                            .font_family(crate::theme::EMOJI_FONT)
                                            .child(emoji.name.unwrap_or_default())
                                            .into_any_element(),
                                    })
                                    .child(count.to_string())
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(Icon::new(IconName::MessageCircle).size_4())
                                    .child(replies.to_string()),
                            )
                            .child(div().text_color(palette.chip_strong).child("•"))
                            .child(relative_time(last_activity)),
                    ),
            )
            .when_some(thumbnail, |s, url| {
                s.child(
                    img(url)
                        .flex_none()
                        .size(px(72.))
                        .rounded(px(8.))
                        .object_fit(ObjectFit::Cover),
                )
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
            .border_color(palette.divider)
            .child(
                Icon::new(IconName::MessagesSquare)
                    .size_5()
                    .text_color(palette.text_faint),
            )
            .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(name));
        // Discord's search card, with New Post at its end.
        let search_card = div()
            .mx_4()
            .mt_4()
            .h(px(50.))
            .pl_3()
            .pr_2()
            .rounded(px(12.))
            .bg(black().opacity(0.08))
            .border_1()
            .border_color(palette.chip)
            .flex()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::Search)
                    .size_6()
                    .text_color(palette.text_muted),
            )
            .child(
                div()
                    .flex_1()
                    .text_lg()
                    .child(Input::new(&self.search).appearance(false)),
            )
            .child(
                Button::new("new-post")
                    .primary()
                    .h_8()
                    .icon(IconName::MessageCircle)
                    .label("New Post")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.composing = !this.composing;
                        cx.notify();
                    })),
            );
        let filter_pill = |id: ElementId, label: String, picked: bool| {
            div()
                .id(id)
                .h_8()
                .px_3()
                .rounded_full()
                .border_1()
                .border_color(if picked { palette.accent } else { palette.chip })
                .bg(if picked {
                    palette.chip_selected
                } else {
                    palette.chip
                })
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_subtle)
                .hover(|s| s.bg(palette.chip_strong))
                .child(label)
        };
        let shown_tags = if self.all_tags { usize::MAX } else { 3 };
        let by_creation = self.by_creation;
        let this = cx.weak_entity();
        let filter_row = forum.map(|forum| {
            div()
                .mx_4()
                .my_4()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    Button::new("sort-and-view")
                        .h_8()
                        .rounded_full()
                        .icon(IconName::ArrowDownUp)
                        .label("Sort & View")
                        .dropdown_menu(move |menu, _, _| {
                            let (recent, created) = (this.clone(), this.clone());
                            menu.item(
                                crate::ui::menus::checkbox_menu_item(
                                    "Recently Active",
                                    IconName::Clock,
                                    !by_creation,
                                )
                                .on_click(move |_, _, cx| {
                                    recent
                                        .update(cx, |this, cx| {
                                            this.by_creation = false;
                                            cx.notify();
                                        })
                                        .ok();
                                }),
                            )
                            .item(
                                crate::ui::menus::checkbox_menu_item(
                                    "Date Posted",
                                    IconName::Calendar,
                                    by_creation,
                                )
                                .on_click(move |_, _, cx| {
                                    created
                                        .update(cx, |this, cx| {
                                            this.by_creation = true;
                                            cx.notify();
                                        })
                                        .ok();
                                }),
                            )
                        }),
                )
                .child(div().w_px().h_6().bg(palette.chip))
                .children(forum.available_tags.iter().take(shown_tags).map(|tag| {
                    let id = tag.id;
                    let label = match &tag.emoji_name {
                        Some(emoji) => format!("{emoji} {}", tag.name),
                        None => tag.name.clone(),
                    };
                    filter_pill(
                        ElementId::Integer(id.0),
                        label,
                        self.filter_tags.contains(&id),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.filter_tags.iter().position(|t| *t == id) {
                            this.filter_tags.remove(i);
                        } else {
                            this.filter_tags.push(id);
                        }
                        cx.notify();
                    }))
                }))
                .when(forum.available_tags.len() > 3, |s| {
                    s.child(
                        filter_pill(
                            "all-tags".into(),
                            if self.all_tags {
                                "Fewer".to_owned()
                            } else {
                                "All".to_owned()
                            },
                            false,
                        )
                        .child(
                            Icon::new(if self.all_tags {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .size_4(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.all_tags = !this.all_tags;
                            cx.notify();
                        })),
                    )
                })
        });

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

        let query = self.search.read(cx).value().to_lowercase();
        let mut threads: Vec<&Channel> = self
            .posts
            .iter()
            .filter_map(|id| store.channels.get(id))
            .filter(|t| {
                query.is_empty()
                    || t.name
                        .as_deref()
                        .is_some_and(|n| n.to_lowercase().contains(&query))
            })
            .filter(|t| {
                self.filter_tags.is_empty()
                    || self
                        .filter_tags
                        .iter()
                        .any(|tag| t.applied_tags.contains(tag))
            })
            .collect();
        if self.by_creation {
            threads.sort_by_key(|t| std::cmp::Reverse(t.id));
        }
        // Pinned posts lead, as in Discord.
        threads.sort_by_key(|t| t.flags & PINNED == 0);
        let posts: Vec<_> = threads
            .into_iter()
            .map(|thread| self.render_post(thread, forum, cx).into_any_element())
            .collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat_bg)
            .child(header)
            .child(
                div()
                    .id("forum-posts")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pb_4()
                    .child(search_card)
                    .children(filter_row)
                    .children(composer)
                    .when_some(guidelines.filter(|_| self.composing), |s, text| {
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
