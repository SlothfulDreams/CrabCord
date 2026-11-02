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

/// Builds a binding with Cmd on macOS and Ctrl elsewhere.
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        // The later binding is the one shown in Settings → Keybinds.
        KeyBinding::new(primary!("t"), ToggleQuickSwitcher, None),
        KeyBinding::new(primary!("k"), ToggleQuickSwitcher, None),
        KeyBinding::new("alt-up", PreviousChannel, None),
        KeyBinding::new("alt-down", NextChannel, None),
        KeyBinding::new("alt-shift-down", NextUnreadChannel, None),
        KeyBinding::new(primary!("u"), ToggleMemberList, None),
        KeyBinding::new(primary!(","), OpenSettings, None),
        KeyBinding::new(primary!("q"), Quit, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
}

#[cfg(test)]
mod tests {
    #[test]
    fn bindings_parse() {
        for binding in [primary!("k"), primary!(","), "alt-up", "alt-shift-down"] {
            assert!(gpui_kit::Keystroke::parse(binding).is_ok(), "{binding}");
        }
    }
}
