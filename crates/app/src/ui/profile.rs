//! The user profile card shown when clicking a name, avatar or mention.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, PoisonError};

use crabcord_api::Snowflake;
use crabcord_api::models::{ActivityType, UserProfile};
use crabcord_store::Change;
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::decorated_avatar;
use super::image_cache::with_image_cache;
use super::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::{hex, palette};

mod activity;
mod badges;
mod popout;

/// The full profile's left column, where its effect plays.
const CARD_WIDTH: f32 = 400.;
/// The full profile dialog's size, as Discord's.
const FULL_WIDTH: f32 = 960.;
const FULL_HEIGHT: f32 = 704.;

/// The full profile's tabs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileTab {
    Activity,
    Friends,
    Servers,
}

/// How wide the popout from a name or avatar is, as Discord draws it.
pub const POPOUT_WIDTH: f32 = 300.;

/// How wide the profile beside a DM is.
pub const PANEL_WIDTH: f32 = 320.;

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
    /// The profile frame drawn around the card, once loaded.
    frame: Option<crabcord_api::models::ProfileFrame>,
    _effect: Option<Task<()>>,
    /// Your note on the user, once it has loaded.
    note: Option<Entity<InputState>>,
    _note_events: Option<Subscription>,
    /// Drawn small: popped out (with a box to message them) or as the
    /// panel beside a DM.
    popout: bool,
    panel: bool,
    tab: ProfileTab,
    message: Option<Entity<InputState>>,
    _message_events: Option<Subscription>,
    /// The banner's colour when they have no banner or banner colour.
    avatar_color: Option<Hsla>,
    _avatar_color: Task<()>,
    /// Redraws the Spotify card's progress each second.
    _tick: Option<Task<()>>,
    /// The details behind the profile's badges (tiers, pictures), once
    /// fetched.
    badge_details: Vec<std::rc::Rc<serde_json::Value>>,
    _badges: Option<Task<()>>,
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
        let avatar = session.read(cx).store.user(user).map(|u| u.avatar_url(96));
        let avatar_color = cx.spawn(async move |this, cx| {
            let Some(url) = avatar else {
                return;
            };
            let color = on_tokio(async move { avatar_color(url).await }).await;
            if let Some(color) = color {
                this.update(cx, |this, cx| {
                    this.avatar_color = Some(hex(color));
                    cx.notify();
                })
                .ok();
            }
        });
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
            frame: None,
            _effect: None,
            note: None,
            _note_events: None,
            popout: false,
            panel: false,
            tab: ProfileTab::Activity,
            message: None,
            _message_events: None,
            avatar_color: None,
            _avatar_color: avatar_color,
            _tick: None,
            badge_details: Vec::new(),
            _badges: None,
            _session_events: session_events,
            _fetch: fetch,
        };
        this.load_effect(cx);
        this.load_badges(cx);
        this
    }

    /// Fetches how the user's profile effect and frame are drawn, if they
    /// have them on.
    fn load_effect(&mut self, cx: &mut Context<Self>) {
        let meta = self.profile.as_ref().and_then(|p| p.user_profile.as_ref());
        let (effect, frame) = (
            meta.and_then(|m| m.profile_effect_sku()),
            meta.and_then(|m| m.profile_frame_sku()),
        );
        if effect.is_none() && frame.is_none() {
            return;
        }
        let client = self.session.read(cx).client.clone();
        self._effect = Some(cx.spawn(async move |this, cx| {
            let fetched = on_tokio(async move {
                let effect = match effect {
                    Some(sku) => client.profile_effect(sku).await?,
                    None => None,
                };
                let frame = match frame {
                    Some(sku) => client.profile_frame(sku).await?,
                    None => None,
                };
                Ok::<_, crabcord_api::Error>((effect, frame))
            })
            .await;
            match fetched {
                Ok((effect, frame)) => {
                    this.update(cx, |this, cx| {
                        this.effect = effect;
                        this.frame = frame;
                        cx.notify();
                    })
                    .ok();
                }
                Err(err) => tracing::debug!("profile effect fetch failed: {err}"),
            }
        }));
    }

    /// The profile effect's layers, scaled to a card `width` wide.
    fn render_effect(&self, width: f32) -> Option<AnyElement> {
        let effect = self.effect.as_ref()?;
        let widest = effect.effects.iter().map(|l| l.width).max()?;
        let scale = width / widest.max(1) as f32;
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
                    // An opening layer plays once: its rest outlasts any visit.
                    let rest = if layer.looping.unwrap_or(true) {
                        layer.loop_delay
                    } else {
                        u32::MAX
                    };
                    super::media::apng(src, size, rest)
                        .absolute()
                        .left(px(layer.position.x as f32 * scale))
                        .top(px(layer.position.y as f32 * scale))
                        .w(px(width))
                        .h(px(height))
                }))
                .into_any_element(),
        )
    }

    /// The profile frame around a card `width` wide: the space it needs
    /// past each edge (top, sides, bottom), the layers behind the card and
    /// those in front, positioned from the card's corner.
    fn render_frame(
        &self,
        width: f32,
    ) -> Option<(Edges<Pixels>, Vec<AnyElement>, Vec<AnyElement>)> {
        let frame = self.frame.as_ref()?;
        let scale = width / frame.inner_width;
        let side = frame.overflow_horizontal * scale;
        let room = Edges {
            top: px(frame.overflow_top * scale),
            right: px(side),
            bottom: px(frame.overflow_bottom * scale),
            left: px(side),
        };
        let (mut back, mut front) = (Vec::new(), Vec::new());
        for layer in &frame.layers {
            // Only the width is given: the picture keeps its proportions.
            let picture = img(frame.layer_url(layer))
                .absolute()
                .left(-room.left)
                .w(px(width + 2. * side));
            let picture = if layer.anchor == "bottom" {
                picture.bottom(-room.bottom)
            } else {
                picture.top(-room.top)
            };
            if layer.order == "back" {
                back.push(picture.into_any_element());
            } else {
                front.push(picture.into_any_element());
            }
        }
        Some((room, back, front))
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
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette().strong)
                        .child("Note (only visible to you)"),
                )
                .child(Input::new(input).small())
                .into_any_element(),
        )
    }
}

/// The colour Discord fills a missing banner with: the first that
/// color-thief finds in the avatar drawn at 96px, every 10th pixel.
async fn avatar_color(url: String) -> Option<u32> {
    static FOUND: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Mutex::default);
    let found = |url: &str| {
        FOUND
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .copied()
    };
    if let Some(color) = found(&url) {
        return Some(color);
    }
    let bytes = crabcord_api::http::fetch_media(&url).await.ok()?;
    let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let palette =
        color_thief::get_palette(image.as_raw(), color_thief::ColorFormat::Rgba, 10, 5).ok()?;
    let first = palette.first()?;
    let color = u32::from(first.r) << 16 | u32::from(first.g) << 8 | u32::from(first.b);
    FOUND
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(url, color);
    Some(color)
}

impl ProfileCard {
    /// The banner's colour: theirs, or one taken from their avatar.
    fn banner_color(&self, user: &crabcord_api::models::User) -> Hsla {
        user.accent_color
            .map(hex)
            .or(self.avatar_color)
            .unwrap_or(palette().rail)
    }

    /// A Nitro profile theme's two colours, if the profile has one.
    fn theme_colors(&self) -> Option<(Hsla, Hsla)> {
        let profile = self.profile.as_ref()?;
        let colors = [&profile.guild_member_profile, &profile.user_profile]
            .into_iter()
            .find_map(|meta| meta.as_ref()?.theme_colors.as_ref())?;
        match colors[..] {
            [primary, accent] => Some((hex(primary), hex(accent))),
            _ => None,
        }
    }
}

/// How much of a profile theme's colour shows through its wash, in the
/// dark themes; the light theme washes it white instead.
const THEME_WASH: f32 = 0.6;

/// The card's colours on a profile theme: light text on the darkened
/// gradient, and rings that match the gradient under the avatar.
fn themed_palette(primary: Hsla) -> crate::theme::Palette {
    let base = *palette();
    let light = base.chat.l > 0.5;
    let (wash, text) = if light {
        (white(), black())
    } else {
        (black(), white())
    };
    let ring = primary.blend(wash.opacity(THEME_WASH));
    crate::theme::Palette {
        chat: transparent_black(),
        input: ring,
        text: text.opacity(0.96),
        strong: text,
        text_muted: text.opacity(0.76),
        text_subtle: text.opacity(0.84),
        text_faint: text.opacity(0.7),
        chip: text.opacity(0.08),
        chip_strong: text.opacity(0.14),
        divider: text.opacity(0.12),
        ..base
    }
}

/// The theme's gradient, from under the banner to above the bottom edge,
/// as Discord lays it out.
fn theme_gradient(primary: Hsla, accent: Hsla, panel: bool) -> Background {
    let (from, to) = if panel { (0.15, 0.9) } else { (0.22, 0.85) };
    linear_gradient(
        180.,
        linear_color_stop(primary, from),
        linear_color_stop(accent, to),
    )
}

/// The wash over a profile theme's gradient, inside its 2px edge.
fn theme_wash(radius: f32) -> Div {
    let light = palette().chat.l > 0.5;
    let wash = if light { white() } else { black() };
    div()
        .absolute()
        .inset(px(2.))
        .rounded(px(radius))
        .bg(wash.opacity(THEME_WASH))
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
            .w(px(FULL_WIDTH))
            .close_button(true)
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
        let spotify = self.spotify_card(palette, cx);
        let store = &self.session.read(cx).store;
        // The fetched profile carries fields the cached user lacks (banner).
        let user = self
            .profile
            .as_ref()
            .map(|p| p.user.clone())
            .or_else(|| store.user(self.user).cloned())
            .unwrap_or_default();
        let me = store.my_id() == self.user;
        let relationship = store
            .relationships
            .values()
            .find(|r| r.user_id.unwrap_or(r.id) == self.user);
        let friend_since = relationship
            .filter(|r| r.kind == crabcord_api::models::RelationshipType::Friend)
            .and_then(|r| r.since);
        let is_friend = friend_since.is_some()
            || relationship
                .is_some_and(|r| r.kind == crabcord_api::models::RelationshipType::Friend);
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
        let banner_color = self.banner_color(&user);
        let banner_url = user
            .banner
            .as_deref()
            .map(|hash| crabcord_api::cdn::user_banner(user.id, hash, 600, true));
        let badges = badges::badge_row(self.badges(), display_name.clone(), false);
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
        let date = |at: chrono::DateTime<chrono::Utc>| {
            at.with_timezone(&chrono::Local)
                .format("%b %-d, %Y")
                .to_string()
        };
        let mut member_since = vec![(None, date(self.user.created_at()))];
        if let Some(guild) = self.guild.and_then(|g| store.guilds.get(&g))
            && let Some(joined) = guild.members.get(&self.user).and_then(|m| m.joined_at)
        {
            member_since.push((guild.properties.icon_url(32), date(joined)));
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
        let mutual_guilds: Vec<(Option<String>, String)> = self
            .profile
            .as_ref()
            .and_then(|p| p.mutual_guilds.as_ref())
            .map_or_default(|guilds| {
                guilds
                    .iter()
                    .filter_map(|g| store.guilds.get(&g.id))
                    .map(|g| (g.properties.icon_url(64), g.properties.name.clone()))
                    .collect()
            });
        let mutual_friends: Vec<(String, String)> = self
            .profile
            .as_ref()
            .and_then(|p| p.mutual_friends.as_ref())
            .map_or_default(|users| {
                users
                    .iter()
                    .map(|u| (u.avatar_url(64), u.display_name().to_owned()))
                    .collect()
            });
        let activities: Vec<String> = store.presences.get(&self.user).map_or_default(|p| {
            p.activities
                .iter()
                .filter(|a| a.kind != ActivityType::Custom)
                // Spotify gets its own card.
                .filter(|a| !(a.kind == ActivityType::Listening && a.name == "Spotify"))
                .map(super::members::activity_line)
                .collect()
        });

        let effect = self.render_effect(CARD_WIDTH);
        let label = |text: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.strong)
                .child(text)
        };
        let user_id = self.user;
        let session = self.session.clone();
        let left = div()
            .relative()
            .flex_none()
            .w(px(CARD_WIDTH))
            .h_full()
            .bg(palette.rail)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(160.))
                    .w_full()
                    .flex_none()
                    .bg(banner_color)
                    .when_some(banner_url, |s, url| {
                        s.child(img(url).size_full().object_fit(ObjectFit::Cover))
                    }),
            )
            .child(
                div()
                    .id("full-profile-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_6()
                    .pt(px(76.))
                    .pb_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_2xl()
                                    .line_height(px(30.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.strong)
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .text_sm()
                                    .text_color(palette.text)
                                    .child(user.tag())
                                    .when_some(pronouns, |s, pronouns| {
                                        s.child(div().size_1().rounded_full().bg(palette.text))
                                            .child(pronouns)
                                    })
                                    .children(super::guild_tag(&user))
                                    .children(badges),
                            ),
                    )
                    .when(!me, |s| {
                        let (message_session, friend_session) = (session.clone(), session.clone());
                        s.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("full-profile-message")
                                        .primary()
                                        .h_8()
                                        .icon(IconName::MessageCircle)
                                        .label("Message")
                                        .on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            let session = message_session.clone();
                                            message_session.update(cx, |s, cx| {
                                                s.open_dm(user_id, cx, move |dm, cx| {
                                                    session.update(cx, |_, cx| {
                                                        cx.emit(SessionEvent::OpenChannel(dm));
                                                    });
                                                });
                                            });
                                        }),
                                )
                                .when(!is_friend, |s| {
                                    s.child(
                                        Button::new("full-profile-add-friend")
                                            .secondary()
                                            .size_8()
                                            .icon(IconName::UserPlus)
                                            .tooltip("Add Friend")
                                            .on_click(move |_, _, cx| {
                                                friend_session.update(cx, |s, cx| {
                                                    s.relationship_action(
                                                        crate::session::RelationshipAction::Accept(
                                                            user_id,
                                                        ),
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                }),
                        )
                    })
                    .when_some(bio, |s, bio| {
                        s.child(div().text_sm().child(render_markdown(bio, &markdown, cx)))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label("Member Since"))
                            .child(div().flex().items_center().gap_2().children(
                                member_since.into_iter().map(|(icon, when)| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_sm()
                                        .text_color(palette.text)
                                        .children(icon.map(|url| img(url).size_4().rounded_full()))
                                        .child(when)
                                }),
                            )),
                    )
                    .when_some(friend_since, |s, since| {
                        s.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(label("Friends Since"))
                                .child(div().text_sm().text_color(palette.text).child(date(since))),
                        )
                    })
                    .when(!roles.is_empty(), |s| {
                        s.child(
                            div().flex().flex_col().gap_1().child(label("Roles")).child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .children(roles.into_iter().map(|(name, color)| {
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(4.))
                                            .bg(palette.chip)
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(
                                                div()
                                                    .size(px(10.))
                                                    .rounded_full()
                                                    .bg(color.map_or(palette.text_faint, hex)),
                                            )
                                            .child(name)
                                    })),
                            ),
                        )
                    })
                    .children(note),
            )
            // Over the banner's edge, so outside the scrolling body.
            .child(
                div()
                    .absolute()
                    .top(px(92.))
                    .left_4()
                    .size(px(136.))
                    .p_2()
                    .rounded_full()
                    .bg(palette.rail)
                    .child(decorated_avatar(
                        if crate::settings::animate_avatars() {
                            user.animated_avatar_url(240)
                        } else {
                            user.avatar_url(240)
                        },
                        px(120.),
                        Some(status),
                        palette.rail,
                        user.avatar_decoration_data.as_ref(),
                    )),
            )
            .children(effect);

        let tab = |id: &'static str, label: String, which: ProfileTab, cx: &Context<Self>| {
            let selected = self.tab == which;
            div()
                .id(id)
                .pb_3()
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = which;
                    cx.notify();
                }))
        };
        let count_label = |count: usize, one: &str, many: &str, none: &str| match count {
            0 => none.to_owned(),
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let list_row = |image: Option<String>, name: String| {
            div()
                .h_12()
                .px_2()
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap_3()
                .hover(|s| s.bg(palette.chip))
                .child(match image {
                    Some(url) => img(url)
                        .size_10()
                        .rounded_full()
                        .flex_none()
                        .into_any_element(),
                    None => div()
                        .size_10()
                        .rounded_full()
                        .bg(palette.chip)
                        .into_any_element(),
                })
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.strong)
                        .child(name),
                )
                .into_any_element()
        };
        let empty = |text: &'static str| {
            div()
                .pt_8()
                .text_sm()
                .text_color(palette.text_muted)
                .child(text)
                .into_any_element()
        };
        let body: Vec<AnyElement> = match self.tab {
            ProfileTab::Activity if activities.is_empty() && spotify.is_none() => {
                vec![empty("Nothing to see here.")]
            }
            ProfileTab::Activity => spotify
                .into_iter()
                .chain(activities.into_iter().map(|activity| {
                    div()
                        .p_4()
                        .rounded(px(8.))
                        .bg(palette.chip)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.strong)
                        .child(activity)
                        .into_any_element()
                }))
                .collect(),
            ProfileTab::Friends if mutual_friends.is_empty() => {
                vec![empty("No friends in common.")]
            }
            ProfileTab::Friends => mutual_friends
                .iter()
                .map(|(url, name)| list_row(Some(url.clone()), name.clone()))
                .collect(),
            ProfileTab::Servers if mutual_guilds.is_empty() => vec![empty("No servers in common.")],
            ProfileTab::Servers => mutual_guilds
                .iter()
                .map(|(url, name)| list_row(url.clone(), name.clone()))
                .collect(),
        };
        let right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .pt_8()
            .px_8()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .gap_6()
                    .border_b_1()
                    .border_color(palette.chip)
                    .child(tab(
                        "tab-activity",
                        "Activity".to_owned(),
                        ProfileTab::Activity,
                        cx,
                    ))
                    .when(!me, |s| {
                        s.child(tab(
                            "tab-friends",
                            count_label(
                                mutual_friends.len(),
                                "Mutual Friend",
                                "Mutual Friends",
                                "No Mutual Friends",
                            ),
                            ProfileTab::Friends,
                            cx,
                        ))
                        .child(tab(
                            "tab-servers",
                            count_label(
                                mutual_guilds.len(),
                                "Mutual Server",
                                "Mutual Servers",
                                "No Mutual Servers",
                            ),
                            ProfileTab::Servers,
                            cx,
                        ))
                    }),
            )
            .child(
                div()
                    .id("full-profile-tab")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(body),
            );
        div()
            .w_full()
            .h(px(FULL_HEIGHT))
            .flex()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(palette.panel)
            .child(left)
            .child(right)
            .into_any_element()
    }
}
