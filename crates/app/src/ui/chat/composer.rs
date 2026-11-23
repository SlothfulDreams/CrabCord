//! The composer: typing, completions, spelling, uploads, replying and
//! editing, pickers, and recording a voice message.

use std::time::{Duration, Instant};

use crabcord_api::models::MessageReference;
use crabcord_api::{CreateMessage, Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::base::input::{self, Position};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ChatEvent, ChatView};
use crate::actions;
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::tip;
use autocomplete::{complete, complete_command, render_suggestions};
use emoji_picker::{EmojiPicker, PickerEvent};
use media_picker::{MediaPicker, MediaPickerEvent, Tab as MediaTab};
use uploads::{FREE_UPLOAD_LIMIT, Upload, upload_chip};

pub mod autocomplete;
pub mod emoji_picker;
pub mod media_picker;
pub mod uploads;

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
        let content = self.composer.read(cx).value().trim().to_owned();
        if content.is_empty() && (self.uploads.is_empty() || self.editing.is_some()) {
            return;
        }
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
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
                    self.composer
                        .update(cx, |state, cx| state.set_value(content, window, cx));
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
        if let Some(reply) = self.reply_to.take() {
            request.message_reference = Some(reply_reference(channel, reply));
        }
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
                };
                this.media_picker = None;
                if let Some(mut request) = request {
                    let channel = this.channel;
                    request.message_reference = this
                        .reply_to
                        .take()
                        .map(|reply| reply_reference(channel, reply));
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
        let picker = cx.new(|cx| EmojiPicker::new(session, guild, window, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &PickerEvent, window, cx| {
                let Some((_, target, _)) = this.picker.take() else {
                    return;
                };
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

    fn check_spelling(&mut self, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        let misspelled = if settings.spellcheck {
            let text = self.composer.read(cx).value();
            crate::spell::misspellings(&text, &settings.dictionary)
        } else {
            Vec::new()
        };
        // The underlines are drawn by this view, so it redraws when they move.
        if misspelled != self.misspelled {
            self.misspelled = misspelled;
            cx.notify();
        }
    }

    /// The corrections to offer for a right-click in the composer, if the
    /// click (which moved the cursor) landed on a misspelled word.
    fn spelling_menu(&mut self, cx: &mut Context<Self>) -> Option<Vec<String>> {
        let cursor = self.composer.read(cx).cursor();
        let range = self
            .misspelled
            .iter()
            .find(|r| r.start <= cursor && cursor <= r.end)?
            .clone();
        let word = self
            .composer
            .read(cx)
            .value()
            .get(range.clone())?
            .to_owned();
        let suggestions = crate::spell::suggestions(&word);
        self.spelling = Some((range, suggestions.clone()));
        Some(suggestions)
    }

    /// Asks for an upload's alt text.
    fn describe_upload(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(upload) = self.uploads.get(index) else {
            return;
        };
        let current = upload.description.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Describe the picture for people who can't see it")
                .default_value(current)
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (input, this) = (input.clone(), this.clone());
            dialog
                .w(px(420.))
                .title("Alt Text")
                .child(Input::new(&input))
                .footer(DialogFooter::new().child(
                    Button::new("alt-save").primary().label("Save").on_click(
                        move |_, window, cx| {
                            let text = input.read(cx).value().trim().to_owned();
                            this.update(cx, |this, cx| {
                                if let Some(upload) = this.uploads.get_mut(index) {
                                    upload.description = text;
                                }
                                cx.notify();
                            })
                            .ok();
                            window.close_dialog(cx);
                        },
                    ),
                ))
        });
    }

    /// Types `text` into the composer where the cursor is.
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.composer
            .update(cx, |state, cx| state.replace(text, window, cx));
        self.focus_composer(window, cx);
    }

    fn use_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((range, suggestions)) = self.spelling.take() else {
            return;
        };
        let Some(word) = suggestions.into_iter().nth(index) else {
            return;
        };
        self.composer.update(cx, |state, cx| {
            state.set_selected_range(range, cx);
            state.replace(word, window, cx);
        });
        self.check_spelling(cx);
        cx.notify();
    }

    fn add_to_dictionary(&mut self, cx: &mut Context<Self>) {
        let Some((range, _)) = self.spelling.take() else {
            return;
        };
        let Some(word) = self
            .composer
            .read(cx)
            .value()
            .get(range)
            .map(str::to_lowercase)
        else {
            return;
        };
        AppSettings::update(cx, |s| {
            if !s.dictionary.contains(&word) {
                s.dictionary.push(word);
            }
        });
        self.check_spelling(cx);
        cx.notify();
    }

    /// Red wavy lines under the misspelled words, drawn over the composer
    /// where the textarea last laid them out.
    fn spelling_underlines(&self) -> impl IntoElement + use<> {
        let composer = self.composer.clone();
        let words = self.misspelled.clone();
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let state = composer.read(cx);
                let style = UnderlineStyle {
                    color: Some(palette().danger),
                    thickness: px(1.),
                    wavy: true,
                };
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for range in &words {
                        let Some(word) = state.range_to_bounds(range) else {
                            continue;
                        };
                        // A word wrapped onto two lines comes back as one
                        // odd box; leave it unmarked.
                        if word.size.width <= px(0.) || word.size.height > px(30.) {
                            continue;
                        }
                        let baseline = point(word.origin.x, word.bottom() - px(3.));
                        window.paint_underline(baseline, word.size.width, &style);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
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
        let text = self.composer.read(cx).value().to_string();
        let (Some(before), Some(after)) = (
            text.get(..completion.range.start),
            text.get(completion.range.end..),
        ) else {
            return;
        };
        let inserted = format!("{} ", suggestion.replacement);
        let new_text = format!("{before}{inserted}{after}");
        let head = &new_text[..before.len() + inserted.len()];
        let line = head.matches('\n').count() as u32;
        let column = head.rsplit('\n').next().map_or(0, |l| l.chars().count()) as u32;
        self.composer.update(cx, |state, cx| {
            state.set_value(new_text, window, cx);
            state.set_cursor_position(Position::new(line, column), window, cx);
        });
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

    pub fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                this.update(cx, |this, cx| this.add_paths(paths, cx)).ok();
            }
            Ok(Err(err)) => tracing::warn!("could not open the file picker: {err}"),
            // Cancelled, or the prompt was dropped.
            Ok(Ok(None)) | Err(_) => {}
        })
        .detach();
    }

    pub(super) fn add_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async move {
            paths
                .iter()
                .filter(|path| path.is_file())
                .map(|path| {
                    Upload::from_path(path).map_err(|err| format!("{}: {err}", path.display()))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = read.await;
            this.update(cx, |this, cx| {
                for result in results {
                    match result {
                        Ok(upload) => this.queue_upload(upload, cx),
                        Err(err) => tracing::warn!("could not read file {err}"),
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn queue_upload(&mut self, upload: Upload, cx: &mut Context<Self>) {
        let premium = self
            .store(cx)
            .me
            .as_ref()
            .is_some_and(|me| me.premium_type.unwrap_or(0) > 0);
        if !premium && upload.data.len() as u64 > FREE_UPLOAD_LIMIT {
            cx.emit(ChatEvent::Notify(
                format!("{} is larger than 10 MB.", upload.name).into(),
            ));
            return;
        }
        if self.uploads.len() >= 10 {
            cx.emit(ChatEvent::Notify("You can attach up to 10 files.".into()));
            return;
        }
        self.uploads.push(upload);
        cx.notify();
    }

    /// Images and files on the clipboard become uploads instead of text.
    fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    self.queue_upload(Upload::from_clipboard_image(image), cx);
                    handled = true;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.add_paths(paths.paths().to_vec(), cx);
                    handled = true;
                }
                _ => {}
            }
        }
        handled
    }

    pub(super) fn start_reply(
        &mut self,
        message: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing = None;
        self.reply_to = Some(message);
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
        self.composer
            .update(cx, |state, cx| state.set_value(content, window, cx));
        self.focus_composer(window, cx);
        self.invalidate_rows(cx);
    }

    fn cancel_compose_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.composer
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.reply_to = None;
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
        let label = if self.editing.is_some() {
            "Editing message".to_owned()
        } else {
            let id = self.reply_to?;
            let message = store.messages(self.channel).and_then(|c| c.find(id))?;
            format!("Replying to {}", store.author_name(message))
        };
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
                        .id("cancel-compose-mode")
                        .cursor_pointer()
                        .hover(|s| s.text_color(palette.text))
                        .child(Icon::new(IconName::X).size_4())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.cancel_compose_mode(window, cx)),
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
                .h(px(56.))
                .rounded_lg()
                .border_1()
                .border_color(palette.divider)
                .bg(palette.input)
                .px_4()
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
                    .rounded_lg()
                    .border_1()
                    .border_color(palette.divider)
                    .bg(palette.input)
                    .px_2()
                    .py(px(6.))
                    .flex()
                    .items_start()
                    .gap_1()
                    .child(
                        composer_button("attach", IconName::CirclePlus)
                            .tooltip(tip("Upload a File"))
                            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
                    )
                    .when(can_poll, |s| {
                        s.child(
                            composer_button("create-poll", IconName::ChartBar)
                                .tooltip(tip("Create Poll"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    super::message::poll::open_create_poll(
                                        this.session.clone(),
                                        this.channel,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    })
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
                            .child(textarea)
                            .when(!self.misspelled.is_empty(), |s| {
                                s.child(self.spelling_underlines())
                            }),
                    )
                    .when(can_record, |s| {
                        s.child(
                            composer_button("record-voice", IconName::Mic)
                                .tooltip(tip("Record a Voice Message"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let channel = this.channel;
                                    this.session
                                        .update(cx, |s, cx| s.start_recording(channel, cx));
                                })),
                        )
                    })
                    .child(
                        composer_button("gif-button", IconName::ImagePlay)
                            .tooltip(tip("Open GIF Picker"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_media_picker(MediaTab::Gifs, window, cx);
                            })),
                    )
                    .child(
                        composer_button("sticker-button", IconName::Sticker)
                            .tooltip(tip("Open Sticker Picker"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_media_picker(MediaTab::Stickers, window, cx);
                            })),
                    )
                    .child(
                        composer_button("emoji-button", IconName::FaceSlightlySmilingPlus)
                            .tooltip(tip("Select Emoji"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_picker(PickerTarget::Composer, window, cx);
                            })),
                    ),
            )
            .into_any_element()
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
fn reply_reference(channel: Snowflake, message: Snowflake) -> MessageReference {
    MessageReference {
        message_id: Some(message),
        channel_id: Some(channel),
        fail_if_not_exists: Some(false),
        ..Default::default()
    }
}

/// The round icon buttons either side of the composer text area.
fn composer_button(id: &'static str, icon: IconName) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .mt(px(6.))
        .p_1()
        .rounded_full()
        .cursor_pointer()
        .text_color(palette.text_muted)
        .hover(|s| s.text_color(palette.text))
        .child(Icon::new(icon).size_6())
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
