//! Discord's "Keyboard Combos" dialog (Ctrl + /): every shortcut as a card
//! with its keys, grouped as Discord groups them. The keys are the ones
//! bound now, so changes made in Settings → Keybinds show here.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::actions;
use crate::theme::palette;

type Combo = (&'static str, &'static dyn Action);

const NAVIGATION: [Combo; 8] = [
    ("Previous server", &actions::PreviousServer),
    ("Next server", &actions::NextServer),
    ("Previous channel", &actions::PreviousChannel),
    ("Next channel", &actions::NextChannel),
    ("Back in page history", &actions::NavigateBack),
    ("Forward in page history", &actions::NavigateForward),
    ("Navigate to current call", &actions::ReturnToCall),
    ("Toggle QuickSwitcher", &actions::ToggleQuickSwitcher),
];

const UNREAD: [Combo; 4] = [
    ("Previous unread channel", &actions::PreviousUnreadChannel),
    ("Next unread channel", &actions::NextUnreadChannel),
    (
        "Previous channel with mentions",
        &actions::PreviousMentionChannel,
    ),
    ("Next channel with mentions", &actions::NextMentionChannel),
];

const VOICE: [Combo; 3] = [
    ("Toggle mute", &actions::ToggleMute),
    ("Toggle deafen", &actions::ToggleDeafen),
    (
        "Start call in private message or group",
        &actions::StartCall,
    ),
];

const CHAT: [Combo; 7] = [
    ("Mark server read", &actions::MarkServerRead),
    ("Toggle pins popout", &actions::TogglePins),
    ("Toggle inbox popout", &actions::ToggleInbox),
    ("Toggle channel member list", &actions::ToggleMemberList),
    ("Toggle emoji picker", &actions::OpenEmojiPicker),
    (
        "Jump to oldest unread message",
        &actions::JumpToOldestUnread,
    ),
    ("Upload a file", &actions::UploadFile),
];

const MISC: [Combo; 4] = [
    ("Get help", &actions::OpenHelp),
    ("Open settings", &actions::OpenSettings),
    ("Toggle Streamer Mode", &actions::ToggleStreamerMode),
    ("Quit", &actions::Quit),
];

/// Keys the chat box handles itself, not through actions.
const TYPED: [(&str, &[&str]); 4] = [
    ("Mark channel as read", &["Esc"]),
    ("Scroll chat up or down", &["Page Up", "Page Down"]),
    ("Edit your last message", &["up"]),
    ("New line", &["Shift", "Enter"]),
];

pub fn open(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, window, cx| {
        dialog
            .w(px(950.))
            .p_0()
            .close_button(false)
            .child(render(window, cx))
    });
}

/// One key, as Discord draws it: a small capitalised chip, arrows as icons.
fn key(name: &str) -> AnyElement {
    let palette = palette();
    let chip = div()
        .h(px(23.))
        .min_w(px(23.))
        .px_1p5()
        .rounded(px(4.))
        .bg(palette.chip_strong)
        .border_b_2()
        .border_color(palette.chip)
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.strong);
    let arrow = match name {
        "up" => Some(IconName::ArrowUp),
        "down" => Some(IconName::ArrowDown),
        "left" => Some(IconName::ArrowLeft),
        "right" => Some(IconName::ArrowRight),
        _ => None,
    };
    match arrow {
        Some(icon) => chip.child(Icon::new(icon).size_3()).into_any_element(),
        None => chip.child(name.to_uppercase()).into_any_element(),
    }
}

/// The keys bound to `action` now, split into chips; none if unbound.
fn keys_for(action: &dyn Action, cx: &App) -> Vec<String> {
    let os = cx.platform_info().os;
    let bindings = cx.key_bindings();
    let bindings = bindings.borrow();
    // The latest binding wins, as in Settings → Keybinds.
    let last = bindings
        .bindings_for_action(action)
        .rev()
        .find_map(|binding| match binding.keystrokes() {
            [key] => Some(key.inner().unparse(os)),
            _ => None,
        });
    last.map_or_default(|keys| keys.split('-').map(str::to_owned).collect())
}

fn card(label: &str, keys: Vec<String>) -> Div {
    let palette = palette();
    div()
        .w(px(208.))
        .min_h(px(80.))
        .p_3()
        .rounded(px(4.))
        .bg(palette.input)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_sm()
                .text_color(palette.text)
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(keys.iter().map(|k| key(k))),
        )
}

fn section(title: &'static str, cards: Vec<Div>) -> Div {
    let palette = palette();
    div()
        .flex()
        .flex_col()
        .gap_3()
        .pb_6()
        .border_b_1()
        .border_color(palette.divider)
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.strong)
                .child(title),
        )
        .child(div().flex().flex_wrap().gap_4().children(cards))
}

fn render(_: &mut Window, cx: &mut App) -> Div {
    let palette = palette();
    let bound = |combos: &[Combo], cx: &App| -> Vec<Div> {
        combos
            .iter()
            .map(|(label, action)| (label, keys_for(*action, cx)))
            .filter(|(_, keys)| !keys.is_empty())
            .map(|(label, keys)| card(label, keys))
            .collect()
    };
    let typed: Vec<Div> = TYPED
        .iter()
        .map(|(label, keys)| card(label, keys.iter().map(|k| (*k).to_owned()).collect()))
        .collect();
    let mut chat = bound(&CHAT, cx);
    chat.extend(typed);
    let mut navigation = bound(&NAVIGATION, cx);
    navigation.extend(bound(&UNREAD, cx));
    let shortcut = keys_for(&actions::ShowShortcuts, cx);
    div()
        .h(px(640.))
        .rounded(px(4.))
        .bg(palette.chat)
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .px_10()
                .py_6()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(palette.divider)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .text_2xl()
                                        .text_color(palette.strong)
                                        .child("Keyboard Combos"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .children(shortcut.iter().map(|k| key(k))),
                                ),
                        )
                        .child(
                            div()
                                .text_color(palette.text)
                                .child("Master these to get around CrabCord at Discord speed"),
                        ),
                )
                .child(
                    div().flex().gap_2().children(
                        [
                            IconName::ArrowLeft,
                            IconName::ArrowDown,
                            IconName::ArrowUp,
                            IconName::ArrowRight,
                        ]
                        .map(|icon| Icon::new(icon).size_10().text_color(palette.strong)),
                    ),
                ),
        )
        .child(
            div()
                .id("keyboard-combos")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_6()
                .flex()
                .flex_col()
                .gap_6()
                .child(section("Navigation", navigation))
                .child(section("Voice and Video", bound(&VOICE, cx)))
                .child(section("Chat", chat))
                .child(section("Miscellaneous", bound(&MISC, cx))),
        )
}
