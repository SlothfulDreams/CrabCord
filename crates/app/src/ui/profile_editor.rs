//! Settings → Profiles: your display name, avatar, pronouns and bio.

use crabcord_gateway::Event;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

pub struct ProfileEditor {
    session: Entity<Session>,
    display_name: Entity<InputState>,
    pronouns: Entity<InputState>,
    bio: Entity<TextareaState>,
    /// A new avatar picked but not saved, as a data URI.
    avatar: Option<String>,
    /// What was loaded, to send only what changed.
    loaded: (String, String, String),
    saving: bool,
}

impl ProfileEditor {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = session
            .read(cx)
            .store
            .me
            .as_ref()
            .and_then(|me| me.user.global_name.clone())
            .unwrap_or_default();
        let display_name = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        let pronouns = cx.new(|cx| InputState::new(window, cx).placeholder("Add your pronouns"));
        let bio = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("Tell everyone a bit about yourself")
        });
        let this = Self {
            session,
            display_name,
            pronouns,
            bio,
            avatar: None,
            loaded: (name, String::new(), String::new()),
            saving: false,
        };
        this.load(window, cx);
        this
    }

    /// Fills in your current bio and pronouns.
    fn load(&self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let (client, me) = (session.client.clone(), session.store.my_id());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(profile) = on_tokio(async move { client.user_profile(me, None).await }).await
            else {
                return;
            };
            let meta = profile.user_profile.unwrap_or_default();
            let (bio, pronouns) = (
                meta.bio.unwrap_or_default(),
                meta.pronouns.unwrap_or_default(),
            );
            this.update_in(cx, |this, window, cx| {
                this.bio
                    .update(cx, |input, cx| input.set_value(bio.clone(), window, cx));
                this.pronouns.update(cx, |input, cx| {
                    input.set_value(pronouns.clone(), window, cx)
                });
                this.loaded.1 = pronouns;
                this.loaded.2 = bio;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pick_avatar(&mut self, cx: &mut Context<Self>) {
        let picked = super::pick_image(cx);
        cx.spawn(async move |this, cx| {
            if let Some((image, _)) = picked.await {
                this.update(cx, |this, cx| {
                    this.avatar = Some(image);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Saves what changed: the account part (name, avatar) and the profile
    /// part (pronouns, bio) go to different places.
    fn save(&mut self, cx: &mut Context<Self>) {
        let name = self.display_name.read(cx).value().trim().to_owned();
        let pronouns = self.pronouns.read(cx).value().trim().to_owned();
        let bio = self.bio.read(cx).value().trim().to_owned();
        let mut account = serde_json::Map::new();
        if name != self.loaded.0 {
            account.insert("global_name".into(), serde_json::json!(name));
        }
        if let Some(avatar) = self.avatar.take() {
            account.insert("avatar".into(), serde_json::json!(avatar));
        }
        let mut profile = serde_json::Map::new();
        if pronouns != self.loaded.1 {
            profile.insert("pronouns".into(), serde_json::json!(pronouns));
        }
        if bio != self.loaded.2 {
            profile.insert("bio".into(), serde_json::json!(bio));
        }
        self.loaded = (name, pronouns, bio);
        self.saving = true;
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let saved: crabcord_api::Result<Option<crabcord_api::models::CurrentUser>> =
                on_tokio(async move {
                    let me = if account.is_empty() {
                        None
                    } else {
                        Some(client.update_me(account.into()).await?)
                    };
                    if !profile.is_empty() {
                        client.update_my_profile(profile.into()).await?;
                    }
                    crabcord_api::Result::Ok(me)
                })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                this.session.update(cx, |session, cx| match saved {
                    Ok(Some(me)) => {
                        session.store.apply(Event::UserUpdate(Box::new(me)));
                        cx.emit(SessionEvent::Notice("Profile saved".into()));
                    }
                    Ok(None) => cx.emit(SessionEvent::Notice("Profile saved".into())),
                    Err(err) => cx.emit(SessionEvent::Error(
                        format!("Couldn't save your profile: {err}").into(),
                    )),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for ProfileEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let label = |text: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_muted)
                .child(text)
        };
        let current = self
            .session
            .read(cx)
            .store
            .me
            .as_ref()
            .map(|me| me.user.avatar_url(160))
            .unwrap_or_default();
        let shown = self.avatar.clone().unwrap_or(current);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(480.))
            .child(label("AVATAR"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(avatar(shown, px(80.), None))
                    .child(
                        Button::new("change-avatar")
                            .secondary()
                            .label("Change Avatar")
                            .on_click(cx.listener(|this, _, _, cx| this.pick_avatar(cx))),
                    ),
            )
            .child(label("DISPLAY NAME"))
            .child(Input::new(&self.display_name))
            .child(label("PRONOUNS"))
            .child(Input::new(&self.pronouns))
            .child(label("ABOUT ME"))
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(palette.input)
                    .child(Textarea::new(&self.bio).appearance(false)),
            )
            .child(
                div().child(
                    Button::new("save-profile")
                        .primary()
                        .label(if self.saving {
                            "Saving…"
                        } else {
                            "Save Changes"
                        })
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
            )
    }
}
