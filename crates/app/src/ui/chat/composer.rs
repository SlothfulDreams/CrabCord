//! The composer: typing, completions, spelling, uploads, replying and
//! editing, pickers, and recording a voice message.

use std::time::{Duration, Instant};

use crabcord_api::models::MessageReference;
use crabcord_api::{AllowedMentions, CreateMessage, Permissions, Snowflake};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::base::input::{self, InlineToken};
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ChatEvent, ChatView};
use crate::actions;
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::menus::{icon_menu_item, menu_item};
use crate::ui::tip;

mod attaching;
pub mod autocomplete;
pub mod emoji_picker;
pub mod media_picker;
mod schedule;
mod spelling;
pub mod uploads;

use autocomplete::{complete, complete_command, render_suggestions};
use emoji_picker::{EmojiPicker, PickerEvent};
use media_picker::{MediaPicker, MediaPickerEvent, Tab as MediaTab};
use uploads::upload_chip;

impl ChatView {
    pub(super) fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    pub(super) fn on_composer_event(
        &mut self,
        composer: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { shift: false, .. } => {
                if self.completion.is_some() {
                    self.accept_completion(None, window, cx);
                } else {
                    self.submit_composer(window, cx);
                }
            }
            InputEvent::Change => {
                self.update_completion(cx);
                self.check_spelling(cx);
                let text = composer.read(cx).value();
                // Like Discord, slash commands don't show you as typing.
                let empty = text.is_empty() || text.starts_with('/');
                let due = self
                    .last_typing
                    .is_none_or(|t| t.elapsed() > TYPING_INTERVAL);
                if !empty && due {
                    self.last_typing = Some(Instant::now());
                    let channel = self.channel;
                    self.session
                        .update(cx, |session, cx| session.trigger_typing(channel, cx));
                }
            }
            _ => {}
        }
    }

    /// Sends the composer text as a new message, or applies it as an edit.
    fn submit_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = emoji_picker::expand_custom_emoji(
            self.store(cx),
            self.guild(cx),
            self.composer.read(cx).value().trim(),
        );
        if content.is_empty() && (self.uploads.is_empty() || self.editing.is_some()) {
            return;
        }
        self.set_composer("", window, cx);
        self.last_typing = None;
        // Replying means the new messages have been seen.
        self.unread_after = None;
        let channel = self.channel;
        if let Some(message) = self.editing.take() {
            self.session.update(cx, |session, cx| {
                session.edit_message(channel, message, content, cx);
            });
            self.invalidate_rows(cx);
            return;
        }
        if let Some(at) = self.scheduled_for.take() {
            self.schedule(content, at, cx);
            return;
        }
        // Discord's built-in /tts: send the rest to be read aloud.
        let can_tts = AppSettings::get(cx).tts
            && self
                .store(cx)
                .permissions_in(channel)
                .contains(Permissions::SEND_TTS_MESSAGES);
        let (content, tts) = match content.strip_prefix("/tts ") {
            Some(rest) if can_tts && !rest.trim().is_empty() => (rest.trim().to_owned(), true),
            _ => (content, false),
        };
        if !tts && content.starts_with('/') && self.uploads.is_empty() {
            let ran = self
                .session
                .update(cx, |session, cx| session.run_command(channel, &content, cx));
            match ran {
                Ok(true) => return,
                Ok(false) => {}
                Err(problem) => {
                    // Put the command back so it can be fixed.
                    self.set_composer(content, window, cx);
                    cx.emit(ChatEvent::Notify(problem.to_string().into()));
                    return;
                }
            }
        }
        let mut request = CreateMessage::text(content);
        request.tts = tts;
        for upload in self.uploads.drain(..) {
            request = request
                .attach(upload.name, upload.data, upload.spoiler)
                .described(&upload.description);
        }
        self.attach_reply(&mut request);
        self.session
            .update(cx, |session, cx| session.send_message(channel, request, cx));
        self.list.scroll_to_end();
    }

    /// Opens the emoji picker for the composer.
    pub fn open_composer_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_picker(PickerTarget::Composer, window, cx);
    }

    /// Opens the GIF and sticker picker on `tab`; GIFs send as their link,
    /// stickers as stickers, replying if a reply is being written.
    fn open_media_picker(&mut self, tab: MediaTab, window: &mut Window, cx: &mut Context<Self>) {
        let (session, guild) = (self.session.clone(), self.guild(cx));
        let picker = cx.new(|cx| MediaPicker::new(session, guild, tab, window, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &MediaPickerEvent, window, cx| {
                let request = match event {
                    MediaPickerEvent::Gif { url } => Some(CreateMessage::text(url.clone())),
                    MediaPickerEvent::Sticker(id) => Some(CreateMessage {
                        nonce: Some(Snowflake::nonce().to_string()),
                        sticker_ids: vec![*id],
                        ..Default::default()
                    }),
                    MediaPickerEvent::Dismissed => None,
                    MediaPickerEvent::Emoji => {
                        this.media_picker = None;
                        this.open_picker(PickerTarget::Composer, window, cx);
                        return;
                    }
                };
                this.media_picker = None;
                if let Some(mut request) = request {
                    let channel = this.channel;
                    this.attach_reply(&mut request);
                    this.session
                        .update(cx, |s, cx| s.send_message(channel, request, cx));
                    this.list.scroll_to_end();
                }
                this.focus_composer(window, cx);
                cx.notify();
            },
        );
        self.picker = None;
        self.media_picker = Some((picker, subscription));
        cx.notify();
    }

    pub(super) fn open_picker(
        &mut self,
        target: PickerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.media_picker = None;
        let guild = self.guild(cx);
        let session = self.session.clone();
        let tabs = matches!(target, PickerTarget::Composer);
        let picker = cx.new(|cx| EmojiPicker::new(session, guild, tabs, window, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &PickerEvent, window, cx| {
                let Some((_, target, _)) = this.picker.take() else {
                    return;
                };
                if let PickerEvent::Media(tab) = event {
                    this.open_media_picker(*tab, window, cx);
                    return;
                }
                if let PickerEvent::Picked(item) = event {
                    match target {
                        PickerTarget::Composer => {
                            let text = item.as_text();
                            this.composer
                                .update(cx, |state, cx| state.insert(text, window, cx));
                        }
                        PickerTarget::React(message) | PickerTarget::SuperReact(message) => {
                            let channel = this.channel;
                            let emoji = item.emoji.clone();
                            let burst = matches!(target, PickerTarget::SuperReact(_));
                            this.session.update(cx, |session, cx| {
                                session.toggle_reaction(channel, message, emoji, burst, cx);
                            });
                        }
                    }
                }
                this.focus_composer(window, cx);
                cx.notify();
            },
        );
        self.picker = Some((picker, target, subscription));
        cx.notify();
    }

    fn update_completion(&mut self, cx: &mut Context<Self>) {
        let state = self.composer.read(cx);
        let text = state.value().to_string();
        let cursor = state.cursor();
        let previous = self.completion.take();
        let had_completion = previous.is_some();
        let channel = self.channel;
        let commands = text
            .starts_with('/')
            .then(|| self.session.update(cx, |s, cx| s.commands(channel, cx)));
        let found = match &commands {
            Some(commands) => complete_command(commands, &text, cursor),
            None => complete(self.store(cx), self.channel, &text, cursor),
        };
        self.completion = found.map(|mut c| {
            // Keep the highlighted row while the list stays the same length.
            if let Some(previous) = previous
                && previous.suggestions.len() == c.suggestions.len()
            {
                c.selected = previous.selected;
            }
            c
        });
        if had_completion || self.completion.is_some() {
            cx.notify();
        }
    }

    /// Types `text` into the composer where the cursor is.
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.composer
            .update(cx, |state, cx| state.replace(text, window, cx));
        self.focus_composer(window, cx);
    }

    fn accept_completion(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(completion) = self.completion.take() else {
            return;
        };
        let index = index.unwrap_or(completion.selected);
        let Some(suggestion) = completion.suggestions.get(index) else {
            return;
        };
        let range = completion.range.clone();
        let replacement = suggestion.replacement.clone();
        // Mentions stay `<@id>` in the text that's sent but show as Discord's
        // "@name" pill, as one unit to the cursor and backspace.
        let token = mention_label(&replacement, &suggestion.label).map(|label| {
            InlineToken::new(replacement.clone(), replacement.clone()).with_label(label)
        });
        self.composer.update(cx, |state, cx| {
            let tokenized = token.is_some_and(|token| {
                state
                    .replace_range_with_token(range.clone(), token, window, cx)
                    .is_ok()
            });
            if tokenized {
                state.insert(" ", window, cx);
            } else {
                // Replaced in place, so earlier mentions keep their pills.
                state.set_selected_range(range, cx);
                state.replace(format!("{replacement} "), window, cx);
            }
        });
        self.check_spelling(cx);
        self.completion = None;
        cx.notify();
    }

    /// Handles a navigation key in the composer; returns whether it was
    /// consumed. The textarea binds these keys to its own actions, which run
    /// before plain key listeners, so they're intercepted as actions.
    fn on_composer_key(
        &mut self,
        key: ComposerKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(completion) = self.completion.as_mut() {
            let count = completion.suggestions.len();
            match key {
                ComposerKey::Up => completion.selected = (completion.selected + count - 1) % count,
                ComposerKey::Down => completion.selected = (completion.selected + 1) % count,
                ComposerKey::Tab => {
                    self.accept_completion(None, window, cx);
                    return true;
                }
                ComposerKey::Escape => self.completion = None,
                ComposerKey::PageUp | ComposerKey::PageDown => return false,
            }
            cx.notify();
            return true;
        }
        match key {
            ComposerKey::Escape if self.reply_to.is_some() || self.editing.is_some() => {
                self.cancel_compose_mode(window, cx);
                true
            }
            // With nothing to cancel, Escape marks the channel read.
            ComposerKey::Escape => {
                self.mark_read(cx);
                false
            }
            // Page keys scroll the messages, a screen at a time.
            ComposerKey::PageUp | ComposerKey::PageDown => {
                let page = self.list.viewport_bounds().size.height * 0.9;
                let page = if key == ComposerKey::PageUp {
                    -page
                } else {
                    page
                };
                self.list.scroll_by(page);
                cx.notify();
                true
            }
            // Up in an empty composer edits your last message.
            ComposerKey::Up if self.composer.read(cx).value().is_empty() => {
                let store = self.store(cx);
                let me = store.my_id();
                let last = store
                    .messages(self.channel)
                    .and_then(|c| {
                        c.iter()
                            .rev()
                            .find(|m| m.author.id == me && m.kind.is_regular())
                    })
                    .map(|m| m.id);
                let Some(last) = last else {
                    return false;
                };
                self.start_edit(last, window, cx);
                true
            }
            _ => false,
        }
    }

    /// A capture-phase action listener that routes `key` to
    /// [`Self::on_composer_key`] and stops the textarea's own handling when
    /// it was consumed.
    fn composer_key_listener<A: Action>(
        key: ComposerKey,
        cx: &Context<Self>,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _: &A, window, cx| {
            if this.on_composer_key(key, window, cx) {
                cx.stop_propagation();
            }
        })
    }

    pub(super) fn start_reply(
        &mut self,
        message: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing = None;
        self.reply_to = Some(message);
        self.reply_mention = true;
        self.focus_composer(window, cx);
        self.invalidate_rows(cx);
    }

    pub(super) fn start_edit(
        &mut self,
        message: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self
            .store(cx)
            .messages(self.channel)
            .and_then(|c| c.find(message))
            .map(|m| m.content.clone());
        let Some(content) = content else {
            return;
        };
        self.reply_to = None;
        self.editing = Some(message);
        self.set_composer(content, window, cx);
        // The cursor starts at the end of the text, as in Discord.
        self.composer.update(cx, |state, cx| {
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
        });
        self.focus_composer(window, cx);
        self.invalidate_rows(cx);
    }

    fn cancel_compose_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.set_composer("", window, cx);
        }
        self.reply_to = None;
        self.scheduled_for = None;
        self.invalidate_rows(cx);
    }

    /// Above the composer of a message request: accept it or ignore it.
    fn render_message_request(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = palette();
        let store = self.store(cx);
        let channel = store
            .channels
            .get(&self.channel)
            .filter(|c| c.is_message_request)?;
        let name = store.private_channel_name(channel);
        let id = self.channel;
        let (accept, ignore) = (self.session.clone(), self.session.clone());
        Some(
            div()
                .mb_2()
                .p_3()
                .rounded_lg()
                .bg(palette.panel)
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child(format!("{name} wants to message you. Accept to reply.")),
                )
                .child(
                    Button::new("ignore-request")
                        .small()
                        .secondary()
                        .label("Ignore")
                        .on_click(move |_, _, cx| {
                            ignore.update(cx, |s, cx| s.ignore_message_request(id, cx));
                        }),
                )
                .child(
                    Button::new("accept-request")
                        .small()
                        .primary()
                        .label("Accept")
                        .on_click(move |_, _, cx| {
                            accept.update(cx, |s, cx| s.accept_message_request(id, cx));
                        }),
                )
                .into_any_element(),
        )
    }

    fn render_compose_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let palette = palette();
        let store = self.store(cx);
        // The reply's author, unless it's yours: Discord bolds the name and
        // offers "@ ON" only for someone else.
        let mut replying_to = None;
        let label = if self.editing.is_some() {
            div().child("Editing message")
        } else if let Some(at) = self.scheduled_for {
            div().child(format!("Scheduling for {}", schedule::describe(at)))
        } else {
            let id = self.reply_to?;
            let message = store.messages(self.channel).and_then(|c| c.find(id))?;
            if message.author.id != store.my_id() {
                replying_to = Some(());
            }
            div().flex().gap_1().child("Replying to").child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .child(store.author_name(message)),
            )
        };
        let mention = self.reply_mention;
        Some(
            div()
                .h(px(32.))
                .px_4()
                .flex()
                .items_center()
                .justify_between()
                .rounded_t_lg()
                .bg(palette.sidebar)
                .text_sm()
                .text_color(palette.text_muted)
                .child(label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .when(replying_to.is_some(), |s| {
                            s.child(
                                div()
                                    .id("reply-mention")
                                    .cursor_pointer()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if mention {
                                        palette.link
                                    } else {
                                        palette.text_muted
                                    })
                                    .child(if mention { "@ ON" } else { "@ OFF" })
                                    .tooltip(tip(if mention {
                                        "Click to disable pinging the original author."
                                    } else {
                                        "Click to enable pinging the original author."
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reply_mention = !this.reply_mention;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id("cancel-compose-mode")
                                .cursor_pointer()
                                .hover(|s| s.text_color(palette.text))
                                .child(Icon::new(IconName::X).size_4())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_compose_mode(window, cx);
                                })),
                        ),
                ),
        )
    }

    /// The suggestion list, reply/edit bar, queued uploads and text area, or
    /// a notice when the user can't post here.
    pub(super) fn render_composer(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        if let Some(guild) = self
            .guild(cx)
            .filter(|guild| self.store(cx).previewing.contains(guild))
        {
            return self.render_preview_bar(guild, cx);
        }
        let permissions = self.store(cx).permissions_in(self.channel);
        if !permissions.contains(Permissions::SEND_MESSAGES) {
            return div()
                .h(px(58.))
                .rounded(px(8.))
                .border_1()
                .border_color(palette.chip.opacity(0.33))
                .bg(palette.input)
                .pl(px(15.))
                .flex()
                .items_center()
                .text_color(palette.text_faint)
                .child("You do not have permission to send messages in this channel.")
                .into_any_element();
        }

        let session = self.session.read(cx);
        if let Some((channel, recorder)) = &session.recording
            && *channel == self.channel
        {
            return self.render_recording(recorder.seconds(), cx);
        }
        let can_poll = permissions.contains(Permissions::SEND_POLLS) && self.editing.is_none();
        let can_record = permissions.contains(Permissions::SEND_VOICE_MESSAGES)
            && self.uploads.is_empty()
            && self.editing.is_none()
            && self.composer.read(cx).value().is_empty();
        let can_thread = permissions.contains(Permissions::CREATE_PUBLIC_THREADS)
            && self.store(cx).channels.get(&self.channel).is_some_and(|c| {
                matches!(
                    c.kind,
                    crabcord_api::models::ChannelType::GuildText
                        | crabcord_api::models::ChannelType::GuildAnnouncement
                )
            });

        let upload_chips = self.uploads.iter().enumerate().map(|(index, upload)| {
            upload_chip(
                index,
                upload,
                cx.listener(move |this, _, _, cx| {
                    if index < this.uploads.len() {
                        this.uploads.remove(index);
                    }
                    cx.notify();
                }),
                cx.listener(move |this, _, _, cx| {
                    if let Some(upload) = this.uploads.get_mut(index) {
                        upload.spoiler = !upload.spoiler;
                    }
                    cx.notify();
                }),
                cx.listener(move |this, _, window, cx| this.describe_upload(index, window, cx)),
            )
        });
        let textarea = Textarea::new(&self.composer)
            .appearance(false)
            .large()
            // Mentions drawn as in a sent message.
            .token(|token, _, _| {
                let palette = crate::theme::palette();
                div()
                    .px(px(2.))
                    .rounded(px(3.))
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if token.is_selected() {
                        palette.mention_text.opacity(0.5)
                    } else {
                        palette.mention_bg
                    })
                    .text_color(palette.mention_text)
                    .child(token.token().label().clone())
            })
            .context_menu({
                let this = cx.weak_entity();
                move |mut menu, _, cx| {
                    let suggestions = this
                        .update(cx, |this, cx| this.spelling_menu(cx))
                        .ok()
                        .flatten();
                    if let Some(suggestions) = suggestions {
                        let actions: [Box<dyn Action>; crate::spell::MAX_SUGGESTIONS] = [
                            Box::new(actions::UseSuggestion1),
                            Box::new(actions::UseSuggestion2),
                            Box::new(actions::UseSuggestion3),
                            Box::new(actions::UseSuggestion4),
                            Box::new(actions::UseSuggestion5),
                        ];
                        for (word, action) in suggestions.into_iter().zip(actions) {
                            menu = menu.menu(word, action);
                        }
                        menu = menu
                            .menu("Add to Dictionary", Box::new(actions::AddToDictionary))
                            .separator();
                    }
                    menu.menu("Cut", Box::new(input::Cut))
                        .menu("Copy", Box::new(input::Copy))
                        .menu("Paste", Box::new(input::Paste))
                        .separator()
                        .menu("Select All", Box::new(input::SelectAll))
                }
            })
            .on_paste({
                let this = cx.weak_entity();
                move |item, _, cx| {
                    this.update(cx, |this, cx| this.paste(item, cx))
                        .unwrap_or(false)
                }
            });

        div()
            .flex()
            .flex_col()
            .when_some(self.completion.as_ref(), |s, completion| {
                let this = cx.weak_entity();
                s.child(render_suggestions(completion, move |index, window, cx| {
                    this.update(cx, |this, cx| {
                        this.accept_completion(Some(index), window, cx);
                    })
                    .ok();
                }))
            })
            .children(self.render_message_request(cx))
            .children(self.render_compose_bar(cx))
            .when(!self.uploads.is_empty(), |s| {
                s.child(
                    div()
                        .flex()
                        .gap_2()
                        .p_2()
                        .rounded_t_lg()
                        .bg(palette.input)
                        .children(upload_chips),
                )
            })
            .child(
                div()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.chip.opacity(0.33))
                    .bg(palette.input)
                    .min_h(px(58.))
                    .pl(px(11.))
                    .pr(px(12.))
                    .py(px(10.))
                    .flex()
                    .items_start()
                    .child(self.attach_menu(can_thread, can_poll, can_record, cx))
                    .capture_action(Self::composer_key_listener::<input::MoveUp>(
                        ComposerKey::Up,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::MoveDown>(
                        ComposerKey::Down,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::IndentInline>(
                        ComposerKey::Tab,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::Escape>(
                        ComposerKey::Escape,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::MovePageUp>(
                        ComposerKey::PageUp,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::MovePageDown>(
                        ComposerKey::PageDown,
                        cx,
                    ))
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion1, window, cx| {
                            this.use_suggestion(0, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion2, window, cx| {
                            this.use_suggestion(1, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion3, window, cx| {
                            this.use_suggestion(2, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion4, window, cx| {
                            this.use_suggestion(3, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion5, window, cx| {
                            this.use_suggestion(4, window, cx);
                        }),
                    )
                    .on_action(cx.listener(|this, _: &actions::AddToDictionary, _, cx| {
                        this.add_to_dictionary(cx);
                    }))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .ml(px(20.))
                            .mr_2()
                            .child(textarea)
                            .when(!self.misspelled.is_empty(), |s| {
                                s.child(self.spelling_underlines())
                            }),
                    )
                    .child(
                        composer_button("gift-button", IconName::Gift)
                            .mr_2()
                            .tooltip(tip("Send a gift"))
                            // Gifting is bought, which happens on the web.
                            .on_click(|_, _, cx| cx.open_url("https://discord.com/nitro")),
                    )
                    .child(
                        composer_button("gif-button", IconName::ImagePlay)
                            .tooltip(tip("Open GIF Picker"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_media_picker(MediaTab::Gifs, window, cx);
                            })),
                    )
                    .child(
                        composer_button("sticker-button", IconName::Sticker)
                            .ml_2()
                            .tooltip(tip("Open Sticker Picker"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_media_picker(MediaTab::Stickers, window, cx);
                            })),
                    )
                    .child(
                        composer_button("emoji-button", Icon::empty().path(crate::assets::SMILE))
                            .ml_2()
                            .tooltip(tip("Select Emoji"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_picker(PickerTarget::Composer, window, cx);
                            })),
                    )
                    .child(
                        composer_button("apps-button", IconName::LayoutGrid)
                            .ml_2()
                            .tooltip(tip("Apps"))
                            .on_click(cx.listener(|this, _, window, cx| this.use_apps(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// Replaces the composer's text. `set_value` sends no change event, so
    /// the spellcheck underlines are redone here.
    fn set_composer(
        &mut self,
        text: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = mention_tokens(text.into(), self.store(cx), self.guild(cx));
        self.composer
            .update(cx, |state, cx| state.set_value(content, window, cx));
        self.check_spelling(cx);
    }

    /// Lists the apps' commands, which is how apps are run here.
    fn use_apps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_composer("/", window, cx);
        self.composer
            .update(cx, |state, cx| state.focus(window, cx));
    }

    /// The plus at the composer's left: Discord's menu for adding files,
    /// polls and (CrabCord's addition) voice messages.
    fn attach_menu(
        &self,
        can_thread: bool,
        can_poll: bool,
        can_record: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let this = cx.weak_entity();
        Button::new("attach")
            .custom(
                ButtonCustomVariant::new(cx)
                    .foreground(palette.text_subtle)
                    .hover(transparent_black())
                    .active(transparent_black()),
            )
            .flex_none()
            .size_8()
            .rounded(px(8.))
            // Flex-none, or the button's own padding squeezes the icon.
            .child(Icon::new(IconName::Plus).size_5().flex_none())
            .dropdown_menu(move |mut menu, window, cx| {
                let upload = this.clone();
                menu = menu.item(icon_menu_item("Upload a File", IconName::FileUp).on_click(
                    move |_, _, cx| {
                        upload.update(cx, |this, cx| this.pick_files(cx)).ok();
                    },
                ));
                if can_thread {
                    let thread = this.clone();
                    menu = menu.item(
                        icon_menu_item("Create Thread", IconName::MessagesSquare).on_click(
                            move |_, window, cx| {
                                thread
                                    .update(cx, |this, cx| {
                                        schedule::open_create_thread(
                                            this.session.clone(),
                                            this.channel,
                                            window,
                                            cx,
                                        );
                                    })
                                    .ok();
                            },
                        ),
                    );
                }
                if can_poll {
                    let poll = this.clone();
                    menu = menu.item(icon_menu_item("Create Poll", IconName::ChartBar).on_click(
                        move |_, window, cx| {
                            poll.update(cx, |this, cx| {
                                super::message::poll::open_create_poll(
                                    this.session.clone(),
                                    this.channel,
                                    window,
                                    cx,
                                );
                            })
                            .ok();
                        },
                    ));
                }
                let apps = this.clone();
                menu = menu.item(icon_menu_item("Use Apps", IconName::LayoutGrid).on_click(
                    move |_, window, cx| {
                        apps.update(cx, |this, cx| this.use_apps(window, cx)).ok();
                    },
                ));
                let when = this.clone();
                menu = menu.submenu_with_icon(
                    Some(
                        Icon::new(IconName::Calendar)
                            .size_5()
                            .text_color(palette.text_subtle),
                    ),
                    "Schedule Message",
                    window,
                    cx,
                    move |mut menu, _, _| {
                        for (label, at) in schedule::presets(chrono::Local::now()) {
                            let when = when.clone();
                            menu = menu.item(menu_item(label).on_click(move |_, window, cx| {
                                when.update(cx, |this, cx| {
                                    this.scheduled_for = Some(at);
                                    this.composer
                                        .update(cx, |state, cx| state.focus(window, cx));
                                    cx.notify();
                                })
                                .ok();
                            }));
                        }
                        menu
                    },
                );
                if can_record {
                    let record = this.clone();
                    menu = menu.item(
                        icon_menu_item("Record a Voice Message", IconName::Mic).on_click(
                            move |_, _, cx| {
                                record
                                    .update(cx, |this, cx| {
                                        let channel = this.channel;
                                        this.session
                                            .update(cx, |s, cx| s.start_recording(channel, cx));
                                    })
                                    .ok();
                            },
                        ),
                    );
                }
                menu
            })
    }

    /// The composer while a voice message records: a timer, and buttons to
    /// throw it away or send it.
    fn render_recording(&self, seconds: f64, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let elapsed = seconds as u64;
        div()
            .h(px(52.))
            .rounded_lg()
            .border_1()
            .border_color(palette.divider)
            .bg(palette.input)
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .child(
                composer_button("discard-voice", IconName::Trash)
                    .tooltip(tip("Discard"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.cancel_recording(cx));
                    })),
            )
            .child(div().size(px(10.)).rounded_full().bg(palette.danger))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(palette.text)
                    .child(format!("Recording… {}:{:02}", elapsed / 60, elapsed % 60)),
            )
            .child(
                Button::new("send-voice")
                    .small()
                    .primary()
                    .label("Send")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let channel = this.channel;
                        let reply = this
                            .reply_to
                            .take()
                            .map(|reply| reply_reference(channel, reply));
                        this.session.update(cx, |s, cx| s.send_recording(reply, cx));
                        this.list.scroll_to_end();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

/// Discord asks clients to send typing at most every ~10s.
const TYPING_INTERVAL: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy)]
pub(super) enum PickerTarget {
    Composer,
    React(Snowflake),
    SuperReact(Snowflake),
}

/// Replies still send if the message they answer was deleted meanwhile.
impl ChatView {
    /// Makes `request` the reply being written, if there is one, without
    /// pinging its author when "@ OFF" is chosen.
    fn attach_reply(&mut self, request: &mut CreateMessage) {
        let Some(reply) = self.reply_to.take() else {
            return;
        };
        request.message_reference = Some(reply_reference(self.channel, reply));
        if !self.reply_mention {
            request.allowed_mentions = Some(AllowedMentions {
                parse: ["users", "roles", "everyone"].map(str::to_owned).to_vec(),
                replied_user: false,
            });
        }
    }
}

/// `text` with its mentions as pills, as an edited message or a command put
/// back shows them.
fn mention_tokens(text: String, store: &Store, guild: Option<Snowflake>) -> input::InputContent {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find('<').map(|i| from + i) {
        let Some(end) = text[start..].find('>').map(|i| start + i + 1) else {
            break;
        };
        let inner = &text[start + 1..end - 1];
        let id = |rest: &str| rest.parse::<u64>().ok().map(Snowflake);
        let label = if let Some(role) = inner.strip_prefix("@&").and_then(id) {
            guild
                .and_then(|g| store.guilds.get(&g))
                .and_then(|g| g.roles.get(&role))
                .map(|r| format!("@{}", r.name))
        } else if let Some(user) = inner
            .strip_prefix('@')
            .map(|r| r.trim_start_matches('!'))
            .and_then(id)
        {
            Some(format!("@{}", store.display_name(guild, user)))
        } else if let Some(channel) = inner.strip_prefix('#').and_then(id) {
            store
                .channels
                .get(&channel)
                .and_then(|c| c.name.clone())
                .map(|name| format!("#{name}"))
        } else {
            None
        };
        if let Some(label) = label {
            found.push((start..end, label));
        }
        from = end;
    }
    let mut content = input::InputContent::new(text.clone());
    for (range, label) in found {
        let token = InlineToken::new(
            text[range.clone()].to_owned(),
            text[range.clone()].to_owned(),
        )
        .with_label(label);
        if let Ok(next) = content.clone().with_token(range, token) {
            content = next;
        }
    }
    content
}

/// What a completed mention shows in the composer: "@name" for people and
/// roles, "#name" for channels. Other completions are plain text.
fn mention_label(replacement: &str, label: &str) -> Option<String> {
    if replacement.starts_with("<@&") {
        Some(label.to_owned())
    } else if replacement.starts_with("<@") {
        Some(format!("@{label}"))
    } else if replacement.starts_with("<#") {
        Some(format!("#{label}"))
    } else {
        None
    }
}

fn reply_reference(channel: Snowflake, message: Snowflake) -> MessageReference {
    MessageReference {
        message_id: Some(message),
        channel_id: Some(channel),
        fail_if_not_exists: Some(false),
        ..Default::default()
    }
}

/// The round icon buttons either side of the composer text area.
fn composer_button(id: &'static str, icon: impl Into<Icon>) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .flex_none()
        .size_8()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .text_color(palette.text_subtle)
        .hover(|s| s.text_color(palette.strong))
        .child(Icon::new(icon).size_5())
}

/// Composer keys with chat-level meaning (completions, editing).
#[derive(Clone, Copy, PartialEq)]
enum ComposerKey {
    Up,
    Down,
    Tab,
    Escape,
    PageUp,
    PageDown,
}
