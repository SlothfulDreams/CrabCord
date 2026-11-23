//! Adding files to a message: picking, dropping and pasting them, and
//! describing a picture.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::uploads::{FREE_UPLOAD_LIMIT, Upload};
use crate::ui::chat::{ChatEvent, ChatView};

impl ChatView {
    /// Asks for an upload's alt text.
    pub(super) fn describe_upload(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(crate) fn add_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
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
    pub(super) fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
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
}
