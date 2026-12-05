//! Right-click menus for channels, servers and users.

use std::rc::Rc;

use crabcord_api::models::{Channel, ChannelType};
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::members::OnUser;
use crate::session::{MuteFor, RelationshipAction, Session, SessionEvent, VoiceModeration};
use crate::settings::AppSettings;
use crate::theme::palette;

/// Fills a context menu for the item with the given ID.
pub type MenuFor =
    Rc<dyn Fn(PopupMenu, Snowflake, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// Mutes for the length chosen, or unmutes with None.
pub type OnMute = Rc<dyn Fn(Option<MuteFor>, &mut App)>;

/// Discord's Mute item: Unmute while muted, otherwise a submenu of how
/// long to mute for, each choice passed to `mute`.
pub fn mute_item(
    menu: PopupMenu,
    muted: bool,
    (mute_label, unmute_label): (&'static str, &'static str),
    mute: OnMute,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    if muted {
        return menu.item(menu_item(unmute_label).on_click(move |_, _, cx| mute(None, cx)));
    }
    menu.submenu(mute_label, window, cx, move |mut menu, _, _| {
        for (length, label) in MuteFor::CHOICES {
            let mute = mute.clone();
            menu = menu.item(menu_item(label).on_click(move |_, _, cx| mute(Some(length), cx)));
        }
        menu
    })
}

/// Discord's right-click menus are this wide at least.
pub const MENU_WIDTH: Pixels = px(188.);

/// One of Discord's menu rows: 14px medium text in a row 36px tall.
pub fn menu_item(label: impl Into<SharedString>) -> PopupMenuItem {
    menu_row(label.into(), None, false)
}

/// A [`menu_item`] with an icon at its left, as the message menu has.
pub fn icon_menu_item(label: impl Into<SharedString>, icon: IconName) -> PopupMenuItem {
    menu_row(label.into(), Some(icon), false)
}

/// A destructive [`menu_item`], in red.
pub fn danger_menu_item(label: impl Into<SharedString>, icon: Option<IconName>) -> PopupMenuItem {
    menu_row(label.into(), icon, true)
}

/// A [`menu_item`] with Discord's checkbox at its right.
pub fn checkbox_menu_item(
    label: impl Into<SharedString>,
    icon: IconName,
    checked: bool,
) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| {
        let palette = palette();
        div()
            .h(px(36.))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.strong)
            .child(
                Icon::new(icon)
                    .size_5()
                    .flex_none()
                    .text_color(palette.text_subtle),
            )
            .child(div().flex_1().child(label.clone()))
            .child(
                div()
                    .flex_none()
                    .size(px(18.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|s| {
                        if checked {
                            s.bg(palette.accent)
                                .text_color(white())
                                .child(Icon::new(IconName::Check).size_3())
                        } else {
                            s.border_1().border_color(palette.text_muted)
                        }
                    }),
            )
    })
}

fn menu_row(label: SharedString, icon: Option<IconName>, danger: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| {
        let palette = palette();
        div()
            .h(px(36.))
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if danger {
                palette.danger
            } else {
                palette.strong
            })
            .children(icon.map(|icon| {
                Icon::new(icon).size_5().flex_none().text_color(if danger {
                    palette.danger
                } else {
                    palette.text_subtle
                })
            }))
            .child(label.clone())
    })
}

/// A menu entry that copies `text` to the clipboard.
pub(super) fn copy_item(label: &'static str, text: String) -> PopupMenuItem {
    menu_item(label)
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

/// A [`copy_item`] with an icon.
pub(super) fn copy_icon_item(label: &'static str, icon: IconName, text: String) -> PopupMenuItem {
    icon_menu_item(label, icon)
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

pub fn channel_menu(session: Entity<Session>) -> MenuFor {
    Rc::new(move |menu, channel_id, window, cx| {
        let menu = menu.min_w(MENU_WIDTH);
        let store = &session.read(cx).store;
        let Some(channel) = store.channels.get(&channel_id) else {
            return menu;
        };
        let muted = store.is_channel_muted(channel);
        let guild = channel.guild_id;
        let link = format!(
            "https://discord.com/channels/{}/{channel_id}",
            guild.map_or_else(|| "@me".to_owned(), |g| g.to_string())
        );
        let developer = AppSettings::get(cx).developer_mode;

        let read_session = session.clone();
        let mute_session = session.clone();
        let labels = if channel.kind.is_private() {
            ("Mute Conversation", "Unmute Conversation")
        } else {
            ("Mute Channel", "Unmute Channel")
        };
        let menu = menu
            .item(menu_item("Mark As Read").on_click(move |_, _, cx| {
                read_session.update(cx, |s, cx| s.ack(channel_id, cx));
            }))
            .separator();
        let mut menu = mute_item(
            menu,
            muted,
            labels,
            Rc::new(move |mute, cx| {
                mute_session.update(cx, |s, cx| s.set_channel_muted(channel_id, mute, cx));
            }),
            window,
            cx,
        )
        .separator()
        .item(copy_item("Copy Link", link));
        // The submenu needed the context; read the store again.
        let store = &session.read(cx).store;
        let Some(channel) = store.channels.get(&channel_id) else {
            return menu;
        };
        if let Some(guild) = guild.filter(|_| !channel.kind.is_thread()) {
            let session = session.clone();
            menu = menu.item(
                menu_item("Notification Settings").on_click(move |_, window, cx| {
                    super::dialogs::notifications::open_notification_settings(
                        session.clone(),
                        super::dialogs::notifications::Notifying::Channel {
                            guild,
                            channel: channel_id,
                        },
                        window,
                        cx,
                    );
                }),
            );
        }
        if developer {
            menu = menu.item(copy_item("Copy Channel ID", channel_id.to_string()));
        }
        let permissions = store.permissions_in(channel_id);
        if guild.is_some() && permissions.contains(Permissions::CREATE_INSTANT_INVITE) {
            let session = session.clone();
            menu =
                menu.separator()
                    .item(menu_item("Invite People").on_click(move |_, window, cx| {
                        super::dialogs::invite::open(session.clone(), channel_id, window, cx);
                    }));
        }
        if channel.kind == ChannelType::GuildAnnouncement {
            let session = session.clone();
            menu = menu.item(menu_item("Follow").on_click(move |_, window, cx| {
                super::dialogs::user_actions::open_follow(session.clone(), channel_id, window, cx);
            }));
        }
        if let Some(guild) = guild.filter(|_| {
            channel.kind == ChannelType::GuildCategory
                && permissions.contains(Permissions::MANAGE_CHANNELS)
        }) {
            let session = session.clone();
            menu = menu.separator().item(menu_item("Create Channel").on_click(
                move |_, window, cx| {
                    super::dialogs::channel::open_create_channel(
                        session.clone(),
                        guild,
                        super::dialogs::channel::Creating::Channel(Some(channel_id)),
                        window,
                        cx,
                    );
                },
            ));
        }
        if guild.is_some() && permissions.contains(Permissions::MANAGE_CHANNELS) {
            let (edit, delete) = (session.clone(), session.clone());
            let name = channel.name.clone().unwrap_or_default();
            menu = menu
                .separator()
                .item(menu_item("Edit Channel").on_click(move |_, window, cx| {
                    super::dialogs::channel::open_edit_channel(
                        edit.clone(),
                        channel_id,
                        window,
                        cx,
                    );
                }))
                .item(menu_item("Delete Channel").on_click(move |_, window, cx| {
                    let session = delete.clone();
                    super::confirm_danger(
                        format!("Delete '{name}'"),
                        "This can't be undone.",
                        "Delete Channel",
                        move |cx| session.update(cx, |s, cx| s.delete_channel(channel_id, cx)),
                        window,
                        cx,
                    );
                }));
        }
        if channel.kind.is_thread() {
            menu = thread_items(menu, &session, channel, permissions, store.my_id());
        }
        if channel.kind == ChannelType::Dm {
            let session = session.clone();
            menu = menu
                .separator()
                .item(menu_item("Close DM").on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.close_dm(channel_id, cx));
                }));
        }
        if channel.kind == ChannelType::GroupDm {
            let session = session.clone();
            menu = menu
                .separator()
                .item(
                    danger_menu_item("Leave Group", None).on_click(move |_, window, cx| {
                        super::dialogs::group_dm::open_leave(
                            session.clone(),
                            channel_id,
                            window,
                            cx,
                        );
                    }),
                );
        }
        menu
    })
}

/// Archive and lock for a thread: its owner may archive it, and those who
/// manage threads may do either.
fn thread_items(
    menu: PopupMenu,
    session: &Entity<Session>,
    thread: &Channel,
    permissions: Permissions,
    me: Snowflake,
) -> PopupMenu {
    use crabcord_api::threads::ThreadAction;
    let manage = permissions.contains(Permissions::MANAGE_THREADS);
    if !manage && thread.owner_id != Some(me) {
        return menu;
    }
    let (archived, locked) = thread
        .thread_metadata
        .as_ref()
        .map_or((false, false), |meta| (meta.archived, meta.locked));
    let id = thread.id;
    let item = |label: &'static str, action: ThreadAction| {
        let session = session.clone();
        menu_item(label).on_click(move |_, _, cx| {
            session.update(cx, |s, cx| s.set_thread_state(id, action, cx));
        })
    };
    let mut menu = menu.separator().item(if archived {
        item("Unarchive Thread", ThreadAction::Unarchive)
    } else {
        item("Archive Thread", ThreadAction::Archive)
    });
    if manage {
        menu = menu.item(if locked {
            item("Unlock Thread", ThreadAction::Unlock)
        } else {
            item("Lock Thread", ThreadAction::Lock)
        });
    }
    menu
}

/// Discord's "Create Event", for those who can make events.
fn create_event_item(
    session: &Entity<Session>,
    guild: Snowflake,
    icon: Option<IconName>,
) -> PopupMenuItem {
    let session = session.clone();
    let item = match icon {
        Some(icon) => icon_menu_item("Create Event", icon),
        None => menu_item("Create Event"),
    };
    item.on_click(move |_, _, cx| {
        session.update(cx, |_, cx| cx.emit(SessionEvent::CreateEvent(guild)));
    })
}

/// Privacy Settings, then for moderators Security Actions and Report Raid.
fn safety_items(
    mut menu: PopupMenu,
    session: &Entity<Session>,
    guild: Snowflake,
    permissions: Permissions,
    icons: bool,
) -> PopupMenu {
    let item = |label: &'static str, icon: IconName| {
        if icons {
            icon_menu_item(label, icon)
        } else {
            menu_item(label)
        }
    };
    let privacy = session.clone();
    menu = menu.item(
        item("Privacy Settings", IconName::Shield).on_click(move |_, window, cx| {
            super::dialogs::server_safety::open_privacy(privacy.clone(), guild, window, cx);
        }),
    );
    // Discord offers these to anyone who can act on a raid.
    if permissions.intersects(
        Permissions::ADMINISTRATOR
            | Permissions::MANAGE_GUILD
            | Permissions::BAN_MEMBERS
            | Permissions::KICK_MEMBERS
            | Permissions::MODERATE_MEMBERS,
    ) {
        let (security, raid) = (session.clone(), session.clone());
        menu = menu
            .item(
                item("Security Actions", IconName::ShieldCheck).on_click(move |_, window, cx| {
                    super::dialogs::server_safety::open_security_actions(
                        security.clone(),
                        guild,
                        window,
                        cx,
                    );
                }),
            )
            .item(
                item("Report Raid", IconName::ShieldAlert).on_click(move |_, window, cx| {
                    super::dialogs::server_safety::open_report_raid(
                        raid.clone(),
                        guild,
                        window,
                        cx,
                    );
                }),
            );
    }
    menu
}

/// Where a server's invites go: the first channel you can invite people
/// into, if any.
pub fn invite_channel(store: &crabcord_store::Store, guild: Snowflake) -> Option<Snowflake> {
    let groups = store.channel_groups(guild);
    let mut channels = groups.iter().flat_map(|group| group.channels.iter());
    let permitted = channels.clone().find(|c| {
        store
            .permissions_in(c.id)
            .contains(Permissions::CREATE_INSTANT_INVITE)
    });
    // Anyone can hand out a server's vanity link.
    let vanity = store
        .guilds
        .get(&guild)
        .is_some_and(|g| g.properties.vanity_url_code.is_some());
    permitted
        .or_else(|| vanity.then(|| channels.next()).flatten())
        .map(|c| c.id)
}

/// The menu under a server's name above its channels, in Discord's order:
/// inviting and apps, what the channel list shows, your profile there, and
/// leaving.
pub fn guild_header_menu(session: Entity<Session>) -> MenuFor {
    Rc::new(move |menu, guild_id, _, cx| {
        let menu = menu.min_w(px(220.));
        let store = &session.read(cx).store;
        let Some(guild) = store.guilds.get(&guild_id) else {
            return menu;
        };
        let owner = guild.properties.owner_id == store.my_id();
        let name = guild.properties.name.clone();
        let permissions = store.guild_permissions(guild_id);
        let settings = store.guild_settings.get(&Some(guild_id));
        let hide_muted = settings.is_some_and(|s| s.hide_muted_channels);
        let picked_only =
            settings.is_some_and(|s| s.flags & crate::session::OPT_IN_CHANNELS_ON != 0);
        let community = guild.properties.features.iter().any(|f| f == "COMMUNITY");
        let change = |change: crate::session::NotificationChange| {
            let session = session.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                session.update(cx, |s, cx| {
                    s.change_notifications(Some(guild_id), change, cx);
                });
            }
        };

        let invite = invite_channel(store, guild_id);
        let invite_session = session.clone();
        let mut menu = menu.item(
            icon_menu_item("Invite to Server", IconName::UserPlus).on_click(
                move |_, window, cx| match invite {
                    Some(channel) => {
                        super::dialogs::invite::open(invite_session.clone(), channel, window, cx);
                    }
                    None => super::dialogs::invite::open_denied(window, cx),
                },
            ),
        );
        let apps = session.clone();
        menu = menu
            .item(
                icon_menu_item("App Directory", IconName::LayoutGrid).on_click(
                    move |_, window, cx| {
                        super::dialogs::app_directory::open(apps.clone(), window, cx);
                    },
                ),
            )
            .separator();
        if permissions.intersects(
            Permissions::MANAGE_GUILD
                | Permissions::MANAGE_ROLES
                | Permissions::MANAGE_EXPRESSIONS
                | Permissions::BAN_MEMBERS,
        ) {
            let session = session.clone();
            menu = menu.item(
                icon_menu_item("Server Settings", IconName::Settings).on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.open_server_settings(guild_id, cx));
                }),
            );
        }
        if permissions.contains(Permissions::MANAGE_CHANNELS) {
            use super::dialogs::channel::{Creating, open_create_channel};
            let create = |label: &'static str, icon: IconName, creating: Creating| {
                let session = session.clone();
                icon_menu_item(label, icon).on_click(move |_, window, cx| {
                    open_create_channel(session.clone(), guild_id, creating, window, cx);
                })
            };
            menu = menu
                .item(create(
                    "Create Channel",
                    IconName::CirclePlus,
                    Creating::Channel(None),
                ))
                .item(create(
                    "Create Category",
                    IconName::FolderPlus,
                    Creating::Category,
                ));
        }
        if permissions.intersects(Permissions::CREATE_EVENTS | Permissions::MANAGE_EVENTS) {
            menu = menu.item(create_event_item(
                &session,
                guild_id,
                Some(IconName::Calendar),
            ));
        }
        if community {
            menu = menu.item(
                checkbox_menu_item("Show All Channels", IconName::Eye, !picked_only).on_click(
                    change(crate::session::NotificationChange::PickedChannelsOnly(
                        !picked_only,
                    )),
                ),
            );
        }
        let notify = session.clone();
        menu = menu.item(
            icon_menu_item("Notification Settings", IconName::Bell).on_click(
                move |_, window, cx| {
                    super::dialogs::notifications::open_notification_settings(
                        notify.clone(),
                        super::dialogs::notifications::Notifying::Server(guild_id),
                        window,
                        cx,
                    );
                },
            ),
        );
        menu = safety_items(menu, &session, guild_id, permissions, true).separator();
        if permissions.contains(Permissions::CHANGE_NICKNAME) {
            let session = session.clone();
            let me = store.my_id();
            menu = menu.item(
                icon_menu_item("Edit Per-server Profile", IconName::Pencil).on_click(
                    move |_, window, cx| {
                        super::dialogs::moderation::open_nickname(
                            session.clone(),
                            guild_id,
                            me,
                            true,
                            window,
                            cx,
                        );
                    },
                ),
            );
        }
        menu = menu.item(
            checkbox_menu_item("Hide Muted Channels", IconName::EyeOff, hide_muted).on_click(
                change(crate::session::NotificationChange::HideMutedChannels(
                    !hide_muted,
                )),
            ),
        );
        if !owner {
            let session = session.clone();
            menu = menu.separator().item(
                danger_menu_item("Leave Server", Some(IconName::LogOut)).on_click(
                    move |_, window, cx| {
                        let session = session.clone();
                        super::confirm_danger(
                            format!("Leave '{name}'"),
                            "You won't be able to rejoin this server unless you are re-invited.",
                            "Leave Server",
                            move |cx| session.update(cx, |s, cx| s.leave_guild(guild_id, cx)),
                            window,
                            cx,
                        );
                    },
                ),
            );
        }
        menu
    })
}

pub fn guild_menu(session: Entity<Session>) -> MenuFor {
    Rc::new(move |menu, guild_id, window, cx| {
        let menu = menu.min_w(MENU_WIDTH);
        let store = &session.read(cx).store;
        let Some(guild) = store.guilds.get(&guild_id) else {
            return menu;
        };
        let muted = store.is_guild_muted(guild_id);
        let owner = guild.properties.owner_id == store.my_id();
        let name = guild.properties.name.clone();
        let developer = AppSettings::get(cx).developer_mode;

        let read_session = session.clone();
        let mute_session = session.clone();
        let leave_session = session.clone();
        let menu = menu
            .item(menu_item("Mark As Read").on_click(move |_, _, cx| {
                read_session.update(cx, |s, cx| s.mark_guild_read(guild_id, cx));
            }))
            .separator();
        let mut menu = mute_item(
            menu,
            muted,
            ("Mute Server", "Unmute Server"),
            Rc::new(move |mute, cx| {
                mute_session.update(cx, |s, cx| s.set_guild_muted(guild_id, mute, cx));
            }),
            window,
            cx,
        )
        .item({
            let session = session.clone();
            menu_item("Notification Settings").on_click(move |_, window, cx| {
                super::dialogs::notifications::open_notification_settings(
                    session.clone(),
                    super::dialogs::notifications::Notifying::Server(guild_id),
                    window,
                    cx,
                );
            })
        });
        // The submenu needed the context; read the store again.
        let store = &session.read(cx).store;
        let Some(guild) = store.guilds.get(&guild_id) else {
            return menu;
        };
        let permissions = store.guild_permissions(guild_id);
        if permissions.contains(Permissions::CHANGE_NICKNAME) {
            let me = store.my_id();
            menu = menu.item(super::dialogs::moderation::nickname_item(
                session.clone(),
                guild_id,
                me,
                true,
            ));
        }
        if guild.properties.features.iter().any(|f| f == "COMMUNITY") {
            use super::dialogs::community::{
                open_browse_channels, open_channels_and_roles, open_server_guide,
            };
            let (roles, browse, guide) = (session.clone(), session.clone(), session.clone());
            menu = menu
                .separator()
                .item(
                    menu_item("Channels & Roles").on_click(move |_, window, cx| {
                        open_channels_and_roles(roles.clone(), guild_id, window, cx);
                    }),
                )
                .item(menu_item("Browse Channels").on_click(move |_, window, cx| {
                    open_browse_channels(browse.clone(), guild_id, window, cx);
                }))
                .item(menu_item("Server Guide").on_click(move |_, window, cx| {
                    let session = guide.clone();
                    let open: super::sidebar::SelectChannel = Rc::new(move |channel, _, cx| {
                        session.update(cx, |_, cx| {
                            cx.emit(SessionEvent::OpenChannel(channel));
                        });
                    });
                    open_server_guide(guide.clone(), guild_id, open, window, cx);
                }));
        }
        if let Some(channel) = invite_channel(store, guild_id) {
            let session = session.clone();
            menu =
                menu.separator()
                    .item(menu_item("Invite People").on_click(move |_, window, cx| {
                        super::dialogs::invite::open(session.clone(), channel, window, cx);
                    }));
        }
        if permissions.intersects(
            Permissions::MANAGE_GUILD
                | Permissions::MANAGE_ROLES
                | Permissions::MANAGE_EXPRESSIONS
                | Permissions::BAN_MEMBERS,
        ) {
            let session = session.clone();
            menu = menu.item(menu_item("Server Settings").on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.open_server_settings(guild_id, cx));
            }));
        }
        if permissions.contains(Permissions::MANAGE_CHANNELS) {
            use super::dialogs::channel::{Creating, open_create_channel};
            let create = |label: &'static str, creating: Creating| {
                let session = session.clone();
                menu_item(label).on_click(move |_, window, cx| {
                    open_create_channel(session.clone(), guild_id, creating, window, cx);
                })
            };
            menu = menu
                .item(create("Create Channel", Creating::Channel(None)))
                .item(create("Create Category", Creating::Category));
        }
        if permissions.intersects(Permissions::CREATE_EVENTS | Permissions::MANAGE_EVENTS) {
            menu = menu.item(create_event_item(&session, guild_id, None));
        }
        menu = safety_items(menu.separator(), &session, guild_id, permissions, false);
        if developer {
            menu = menu
                .separator()
                .item(copy_item("Copy Server ID", guild_id.to_string()));
        }
        if !owner {
            menu =
                menu.separator()
                    .item(menu_item("Leave Server").on_click(move |_, window, cx| {
                        let session = leave_session.clone();
                        super::confirm_danger(
                            format!("Leave '{name}'"),
                            "You won't be able to rejoin this server unless you are re-invited.",
                            "Leave Server",
                            move |cx| session.update(cx, |s, cx| s.leave_guild(guild_id, cx)),
                            window,
                            cx,
                        );
                    }));
        }
        menu
    })
}

/// For someone in a call: how loud they play for you, and, for the
/// server's voice moderators, muting, deafening and moving them.
pub fn voice_user_menu(session: Entity<Session>, guild: Snowflake) -> MenuFor {
    Rc::new(move |mut menu, user, _, cx| {
        let store = &session.read(cx).store;
        let me = store.my_id();
        if user != me {
            let muted = AppSettings::get(cx).muted_users.contains(&user);
            let (volume, mute) = (session.clone(), session.clone());
            menu = menu
                .item(menu_item("User Volume").on_click(move |_, window, cx| {
                    super::dialogs::user_actions::open_user_volume(
                        volume.clone(),
                        user,
                        window,
                        cx,
                    );
                }))
                .item(menu_item("Mute").checked(muted).on_click(move |_, _, cx| {
                    mute.update(cx, |s, cx| {
                        s.set_user_volume(user, None, Some(!muted), cx);
                    });
                }));
        }
        let state = store
            .guilds
            .get(&guild)
            .and_then(|g| g.voice_states.get(&user));
        let permissions = state
            .and_then(|state| state.channel_id)
            .map_or_default(|channel| store.permissions_in(channel));
        let (server_muted, server_deafened) = state.map_or((false, false), |s| (s.mute, s.deaf));
        let act = |label: &'static str, checked: bool, action: VoiceModeration| {
            let session = session.clone();
            menu_item(label).checked(checked).on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.moderate_voice(guild, user, action, cx));
            })
        };
        let mut moderation = Vec::new();
        if permissions.contains(Permissions::MUTE_MEMBERS) {
            moderation.push(act(
                "Server Mute",
                server_muted,
                VoiceModeration::Mute(!server_muted),
            ));
        }
        if permissions.contains(Permissions::DEAFEN_MEMBERS) {
            moderation.push(act(
                "Server Deafen",
                server_deafened,
                VoiceModeration::Deafen(!server_deafened),
            ));
        }
        if permissions.contains(Permissions::MOVE_MEMBERS) {
            let session = session.clone();
            moderation.push(menu_item("Move To").on_click(move |_, window, cx| {
                super::dialogs::user_actions::open_move(session.clone(), guild, user, window, cx);
            }));
            moderation.push(act("Disconnect", false, VoiceModeration::Move(None)));
        }
        if !moderation.is_empty() {
            menu = menu.separator();
            for item in moderation {
                menu = menu.item(item);
            }
        }
        menu
    })
}

/// Add, accept or remove a friend, and block or unblock.
fn relationship_items(
    mut menu: PopupMenu,
    session: &Entity<Session>,
    user: Snowflake,
    bot: bool,
    cx: &App,
) -> PopupMenu {
    use crabcord_api::models::RelationshipType;
    let kind = session
        .read(cx)
        .store
        .relationships
        .get(&user)
        .map_or(RelationshipType::None, |r| r.kind);
    let item = |label: &'static str, action: RelationshipAction| {
        let session = session.clone();
        menu_item(label).on_click(move |_, _, cx| {
            session.update(cx, |s, cx| s.relationship_action(action, cx));
        })
    };
    let friend = match kind {
        _ if bot => None,
        RelationshipType::Friend => Some(item("Remove Friend", RelationshipAction::Remove(user))),
        RelationshipType::IncomingRequest => Some(item(
            "Accept Friend Request",
            RelationshipAction::Accept(user),
        )),
        RelationshipType::OutgoingRequest => Some(item(
            "Cancel Friend Request",
            RelationshipAction::Remove(user),
        )),
        RelationshipType::Blocked => None,
        _ => Some(item("Add Friend", RelationshipAction::Accept(user))),
    };
    if let Some(friend) = friend {
        menu = menu.item(friend);
    }
    menu.item(if kind == RelationshipType::Blocked {
        item("Unblock", RelationshipAction::Remove(user))
    } else {
        item("Block", RelationshipAction::Block(user))
    })
}

/// Actions on a user, with moderation entries when the current user has the
/// permissions for them in `guild`.
pub fn user_menu(
    session: Entity<Session>,
    guild: Option<Snowflake>,
    on_profile: OnUser,
    on_message: OnUser,
) -> MenuFor {
    Rc::new(move |menu, user_id, _, cx| {
        let menu = menu.min_w(MENU_WIDTH);
        let store = &session.read(cx).store;
        let me = store.my_id();
        let user = store.user(user_id);
        let username = user.map_or_default(|u| u.username.clone());
        let bot = user.is_some_and(|u| u.bot);
        let developer = AppSettings::get(cx).developer_mode;
        let guild_permissions = guild
            .and_then(|g| {
                let guild = store.guilds.get(&g)?;
                Some(guild.channels.iter().fold(Permissions::empty(), |acc, c| {
                    acc | store.permissions_in(*c)
                }))
            })
            .unwrap_or_default();

        let on_profile = on_profile.clone();
        let mut menu = menu.item(
            menu_item("Profile").on_click(move |_, window, cx| on_profile(user_id, window, cx)),
        );
        if user_id != me {
            let (on_message, mention, call) =
                (on_message.clone(), session.clone(), session.clone());
            menu = menu
                .item(menu_item("Mention").on_click(move |_, _, cx| {
                    mention.update(cx, |_, cx| cx.emit(SessionEvent::Mention(user_id)));
                }))
                .item(
                    menu_item("Message")
                        .on_click(move |_, window, cx| on_message(user_id, window, cx)),
                );
            if !bot {
                menu = menu.item(menu_item("Call").on_click(move |_, _, cx| {
                    call.update(cx, |s, cx| s.call_user(user_id, cx));
                }));
            }
            let note = session.clone();
            menu = menu.item(menu_item("Add Note").on_click(move |_, window, cx| {
                super::dialogs::user_actions::open_note(note.clone(), user_id, window, cx);
            }));
            let friend = store
                .relationships
                .get(&user_id)
                .is_some_and(|r| r.kind == crabcord_api::models::RelationshipType::Friend);
            if friend {
                let nickname = session.clone();
                menu = menu.item(menu_item("Edit Friend Nickname").on_click(
                    move |_, window, cx| {
                        super::dialogs::user_actions::open_friend_nickname(
                            nickname.clone(),
                            user_id,
                            window,
                            cx,
                        );
                    },
                ));
            }
        }
        menu = menu.separator().item(copy_item("Copy Username", username));
        if developer {
            menu = menu.item(copy_item("Copy User ID", user_id.to_string()));
        }
        if user_id != me {
            menu = relationship_items(menu.separator(), &session, user_id, bot, cx);
            let report = session.clone();
            menu = menu.item(menu_item("Report User").on_click(move |_, window, cx| {
                let reported = super::dialogs::report::Reported::User(user_id);
                super::dialogs::report::open(report.clone(), reported, window, cx);
            }));
            let invite = session.clone();
            menu = menu.item(
                menu_item("Invite to Server").on_click(move |_, window, cx| {
                    super::dialogs::user_actions::open_invite(invite.clone(), user_id, window, cx);
                }),
            );
        }
        if let Some(guild) = guild.filter(|_| guild_permissions.contains(Permissions::MANAGE_ROLES))
        {
            let roles = session.clone();
            menu = menu.item(menu_item("Roles").on_click(move |_, window, cx| {
                super::dialogs::user_actions::open_roles(roles.clone(), guild, user_id, window, cx);
            }));
        }
        if let Some(guild) = guild {
            let own = user_id == me;
            let allowed = if own {
                Permissions::CHANGE_NICKNAME
            } else {
                Permissions::MANAGE_NICKNAMES
            };
            if guild_permissions.contains(allowed) {
                menu = menu.item(super::dialogs::moderation::nickname_item(
                    session.clone(),
                    guild,
                    user_id,
                    own,
                ));
            }
        }
        if let Some(guild) = guild.filter(|_| user_id != me) {
            let mut moderation = Vec::new();
            if guild_permissions.contains(Permissions::MODERATE_MEMBERS) {
                moderation.push(super::dialogs::moderation::timeout_item(
                    session.clone(),
                    guild,
                    user_id,
                ));
            }
            if guild_permissions.contains(Permissions::KICK_MEMBERS) {
                moderation.push(super::dialogs::moderation::kick_item(
                    session.clone(),
                    guild,
                    user_id,
                ));
            }
            if guild_permissions.contains(Permissions::BAN_MEMBERS) {
                moderation.push(super::dialogs::moderation::ban_item(
                    session.clone(),
                    guild,
                    user_id,
                ));
            }
            if !moderation.is_empty() {
                menu = menu.separator();
                for item in moderation {
                    menu = menu.item(item);
                }
            }
        }
        menu
    })
}
