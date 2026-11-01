//! Application-wide actions and their default key bindings.

use gpui_kit::{App, KeyBinding, actions};

actions!(
    crabcord,
    [
        /// Opens the quick switcher.
        ToggleQuickSwitcher,
        /// Moves to the channel above in the sidebar.
        PreviousChannel,
        /// Moves to the channel below in the sidebar.
        NextChannel,
        /// Jumps to the next channel with unread messages.
        NextUnreadChannel,
        /// Shows or hides the member list.
        ToggleMemberList,
        /// Opens user settings.
        OpenSettings,
        /// Quits the application.
        Quit,
    ]
);

pub fn bind_keys(cx: &mut App) {
    // `secondary` is Cmd on macOS and Ctrl elsewhere.
    cx.bind_keys([
        KeyBinding::new("secondary-k", ToggleQuickSwitcher, None),
        KeyBinding::new("secondary-t", ToggleQuickSwitcher, None),
        KeyBinding::new("alt-up", PreviousChannel, None),
        KeyBinding::new("alt-down", NextChannel, None),
        KeyBinding::new("alt-shift-down", NextUnreadChannel, None),
        KeyBinding::new("secondary-u", ToggleMemberList, None),
        KeyBinding::new("secondary-,", OpenSettings, None),
        KeyBinding::new("secondary-q", Quit, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
}
