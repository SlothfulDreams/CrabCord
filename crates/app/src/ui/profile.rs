//! The user profile card shown when clicking a name, avatar or mention.

use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::UserProfile;
use crabcord_store::Change;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::decorated_avatar;
use super::field_label;
use super::image_cache::with_image_cache;
use super::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::{hex, palette};

mod popout;

/// How wide the profile card is drawn.
const CARD_WIDTH: f32 = 360.;

/// How wide the popout from a name or avatar is, as Discord draws it.
pub const POPOUT_WIDTH: f32 = 300.;

/// How wide the profile beside a DM is.
pub const PANEL_WIDTH: f32 = 340.;

/// What the profile popout asks of whoever shows it.
pub enum ProfileEvent {
    /// Swap the popout for the full profile.
    OpenFull,
    /// Send this to the user in a DM, and go there.
    Message(String),
}

impl EventEmitter<ProfileEvent> for ProfileCard {}

pub struct ProfileCard {
    session: Entity<Session>,
    user: Snowflake,
    guild: Option<Snowflake>,
    profile: Option<UserProfile>,
    /// The profile effect drawn over the card, once loaded.
    effect: Option<crabcord_api::models::ProfileEffect>,
    _effect: Option<Task<()>>,
    /// Your note on the user, once it has loaded.
    note: Option<Entity<InputState>>,
    _note_events: Option<Subscription>,
    /// Drawn small: popped out (with a box to message them) or as the
    /// panel beside a DM.
    popout: bool,
    panel: bool,
    message: Option<Entity<InputState>>,
    _message_events: Option<Subscription>,
    _session_events: Subscription,
    _fetch: Task<()>,
}

impl ProfileCard {
    /// The card for the popout beside a name or avatar.
    pub fn popout(
        session: Entity<Session>,
        user: Snowflake,
        guild: Option<Snowflake>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(session, user, guild, cx);
        this.popout = true;
        this
    }

    /// The card beside a DM, as tall as the chat.
    pub fn panel(session: Entity<Session>, user: Snowflake, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(session, user, None, cx);
        this.popout = true;
        this.panel = true;
        this
    }

    fn new(
        session: Entity<Session>,
        user: Snowflake,
        guild: Option<Snowflake>,
        cx: &mut Context<Self>,
    ) -> Self {
        let cached = session.read(cx).cached_profile(user, guild);
        let fetch = match cached {
            Some(_) => Task::ready(()),
            None => {
                let client = session.read(cx).client.clone();
                cx.spawn(async move |this, cx| {
                    let result =
                        on_tokio(async move { client.user_profile(user, guild).await }).await;
                    match result {
                        Ok(profile) => {
                            this.update(cx, |this, cx| {
                                this.session.update(cx, |session, _| {
                                    session.remember_profile(user, guild, profile.clone());
                                });
                                this.profile = Some(profile);
                                this.load_effect(cx);
                                cx.notify();
                            })
                            .ok();
                        }
                        Err(err) => tracing::debug!("profile fetch failed: {err}"),
                    }
                })
            }
        };
        session.update(cx, |session, cx| session.load_note(user, cx));
        let session_events = cx.subscribe(&session, |_, _, event: &SessionEvent, cx| {
            if matches!(event, SessionEvent::Changed(Change::User)) {
                cx.notify();
            }
        });
        let mut this = Self {
            session,
            user,
            guild,
            profile: cached,
            effect: None,
            _effect: None,
            note: None,
            _note_events: None,
            popout: false,
            panel: false,
            message: None,
            _message_events: None,
            _session_events: session_events,
            _fetch: fetch,
        };
        this.load_effect(cx);
        this
    }

    /// Fetches how the user's profile effect is drawn, if they have one.
    fn load_effect(&mut self, cx: &mut Context<Self>) {
        let Some(sku) = self
            .profile
            .as_ref()
            .and_then(|p| p.user_profile.as_ref()?.profile_effect_sku())
        else {
            return;
        };
        let client = self.session.read(cx).client.clone();
        self._effect = Some(cx.spawn(async move |this, cx| {
            match on_tokio(async move { client.profile_effect(sku).await }).await {
                Ok(effect) => {
                    this.update(cx, |this, cx| {
                        this.effect = effect;
                        cx.notify();
                    })
                    .ok();
                }
                Err(err) => tracing::debug!("profile effect fetch failed: {err}"),
            }
        }));
    }

    /// The profile effect's layers, scaled to the card.
    fn render_effect(&self) -> Option<AnyElement> {
        let effect = self.effect.as_ref()?;
        let widest = effect.effects.iter().map(|l| l.width).max()?;
        let scale = CARD_WIDTH / widest.max(1) as f32;
        let mut layers: Vec<_> = effect.effects.iter().collect();
        layers.sort_by_key(|l| l.z_index);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .overflow_hidden()
                .children(layers.into_iter().map(|layer| {
                    // A layer with several pictures picks one per user.
                    let src = match layer.randomized_sources.len() {
                        0 => layer.src.clone(),
                        n => layer.randomized_sources[(self.user.0 % n as u64) as usize]
                            .src
                            .clone(),
                    };
                    let (width, height) = (layer.width as f32 * scale, layer.height as f32 * scale);
                    let size = (width.round() as u32, height.round() as u32);
                    super::media::apng(src, size, layer.loop_delay)
                        .absolute()
                        .left(px(layer.position.x as f32 * scale))
                        .top(px(layer.position.y as f32 * scale))
                        .w(px(width))
                        .h(px(height))
                }))
                .into_any_element(),
        )
    }

    /// The note field, made once the note has loaded. It saves when you
    /// press Enter or leave it.
    fn note_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.note.is_none() {
            let session = self.session.read(cx);
            if self.user == session.store.my_id() {
                return None;
            }
            let current = session.store.user_notes.get(&self.user)?.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Click to add a note")
                    .default_value(current)
            });
            let (session, user) = (self.session.clone(), self.user);
            self._note_events = Some(cx.subscribe(&input, move |_, input, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let note = input.read(cx).value().trim().to_owned();
                    session.update(cx, |s, cx| s.set_note(user, note, cx));
                }
            }));
            self.note = Some(input);
        }
        let input = self.note.as_ref()?;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(field_label("NOTE"))
                .child(Input::new(input).small())
                .into_any_element(),
        )
    }
}

pub fn open_profile(
    session: Entity<Session>,
    user: Snowflake,
    guild: Option<Snowflake>,
    window: &mut Window,
    cx: &mut App,
) {
    let card = cx.new(|cx| ProfileCard::new(session, user, guild, cx));
    window.open_dialog(cx, move |dialog, _, cx| {
        dialog
            .w(px(CARD_WIDTH))
            .close_button(false)
            .p_0()
            .child(with_image_cache(card.clone(), cx))
    });
}

impl Render for ProfileCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.popout {
            return self.render_popout(window, cx).into_any_element();
        }
        let note = self.note_field(window, cx);
        let palette = palette();
        let store = &self.session.read(cx).store;
        // The fetched profile carries fields the cached user lacks (banner).
        let user = self
            .profile
            .as_ref()
            .map(|p| p.user.clone())
            .or_else(|| store.user(self.user).cloned())
            .unwrap_or_default();
        let display_name = store.display_name(self.guild, self.user);
        let status = store.status(self.user);
        // A server bio takes the place of the account-wide one.
        let bio = self.profile.as_ref().and_then(|p| {
            [&p.guild_member_profile, &p.user_profile]
                .into_iter()
                .filter_map(|meta| meta.as_ref()?.bio.as_deref())
                .find(|bio| !bio.is_empty())
        });
        let pronouns = self
            .profile
            .as_ref()
            .and_then(|p| p.user_profile.as_ref()?.pronouns.clone())
            .filter(|p| !p.is_empty());
        let banner_color = user.accent_color.map_or(palette.accent, hex);
        let banner_url = user
            .banner
            .as_deref()
            .map(|hash| crabcord_api::cdn::user_banner(user.id, hash, 600, true));

        let roles: Vec<_> = self
            .guild
            .and_then(|g| {
                let guild = store.guilds.get(&g)?;
                let member = guild.members.get(&self.user)?;
                let mut roles: Vec<_> = member
                    .roles
                    .iter()
                    .filter_map(|r| guild.roles.get(r))
                    .collect();
                roles.sort_by_key(|r| std::cmp::Reverse(r.position));
                Some(
                    roles
                        .into_iter()
                        .map(|r| (r.name.clone(), r.primary_color()))
                        .collect(),
                )
            })
            .unwrap_or_default();

        // When they joined Discord (from their ID) and this server.
        let date = |at: chrono::DateTime<chrono::Utc>| {
            at.with_timezone(&chrono::Local)
                .format("%b %-d, %Y")
                .to_string()
        };
        let mut member_since = vec![format!("Discord: {}", date(self.user.created_at()))];
        if let Some(guild) = self.guild.and_then(|g| store.guilds.get(&g))
            && let Some(joined) = guild.members.get(&self.user).and_then(|m| m.joined_at)
        {
            member_since.push(format!("{}: {}", guild.properties.name, date(joined)));
        }
        let markdown = MarkdownContext {
            store,
            guild: self.guild,
            id: format!("profile-{}", self.user).into(),
            spoilers_revealed: false,
            on_link: Rc::new(|target, window, cx| match target {
                LinkTarget::Url(url) => cx.open_url(&url),
                LinkTarget::MaskedUrl(url) => super::links::open_masked(url, window, cx),
                _ => {}
            }),
        };

        let effect = self.render_effect();
        div()
            .relative()
            .w_full()
            .rounded_lg()
            .overflow_hidden()
            .bg(palette.sidebar)
            .child(
                div()
                    .h(px(100.))
                    .w_full()
                    .bg(banner_color)
                    .when_some(banner_url, |s, url| {
                        s.child(img(url).size_full().object_fit(ObjectFit::Cover))
                    }),
            )
            .child(
                div()
                    .relative()
                    .px_4()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .mt(-px(40.))
                            .size(px(88.))
                            .rounded_full()
                            .border_4()
                            .border_color(palette.sidebar)
                            .child(decorated_avatar(
                                if crate::settings::animate_avatars() {
                                    user.animated_avatar_url(160)
                                } else {
                                    user.avatar_url(160)
                                },
                                px(80.),
                                Some(status),
                                palette.sidebar,
                                user.avatar_decoration_data.as_ref(),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_muted)
                                    .child(user.tag()),
                            )
                            .when_some(pronouns, |s, pronouns| {
                                s.child(
                                    div()
                                        .text_sm()
                                        .text_color(palette.text_muted)
                                        .child(pronouns),
                                )
                            }),
                    )
                    .when_some(bio, |s, bio| {
                        s.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(field_label("ABOUT ME"))
                                .child(div().text_sm().child(render_markdown(bio, &markdown, cx))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("MEMBER SINCE"))
                            .children(member_since.into_iter().map(|line| {
                                div().text_sm().text_color(palette.text_muted).child(line)
                            })),
                    )
                    .children(note)
                    .when(!roles.is_empty(), |s| {
                        s.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(field_label("ROLES"))
                                .child(div().flex().flex_wrap().gap_1().children(
                                    roles.into_iter().map(|(name, color)| {
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_md()
                                            .bg(palette.input)
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .child(
                                                div()
                                                    .size(px(10.))
                                                    .rounded_full()
                                                    .bg(color.map_or(palette.text_faint, hex)),
                                            )
                                            .child(name)
                                    }),
                                )),
                        )
                    }),
            )
            .children(effect)
            .into_any_element()
    }
}
