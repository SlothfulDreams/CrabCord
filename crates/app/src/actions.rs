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
        /// Jumps to the previous channel with unread messages.
        PreviousUnreadChannel,
        /// Jumps to the next channel with unread messages.
        NextUnreadChannel,
        /// Jumps to the previous channel that mentions you.
        PreviousMentionChannel,
        /// Jumps to the next channel that mentions you.
        NextMentionChannel,
        /// Moves to the server above in the rail.
        PreviousServer,
        /// Moves to the server below in the rail.
        NextServer,
        /// Goes back to the previously viewed channel.
        NavigateBack,
        /// Goes forward again after going back.
        NavigateForward,
        /// Opens or closes the inbox (recent mentions).
        ToggleInbox,
        /// Opens or closes the channel's pinned messages.
        TogglePins,
        /// Mutes or unmutes the microphone.
        ToggleMute,
        /// Deafens or undeafens.
        ToggleDeafen,
        /// Marks every channel in the current server read.
        MarkServerRead,
        /// Picks files to upload to the current channel.
        UploadFile,
        /// Opens the emoji picker for the composer.
        OpenEmojiPicker,
        /// Opens the voice channel you're connected to.
        ReturnToCall,
        /// Starts a call in the current direct message.
        StartCall,
        /// Opens Discord's help centre.
        OpenHelp,
        /// Shows the keyboard shortcuts.
        ShowShortcuts,
        /// Scrolls the chat to the oldest unread message.
        JumpToOldestUnread,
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

/// Back and forward: Alt+arrows, or Cmd+[ and Cmd+] on macOS.
const BACK: &str = if cfg!(target_os = "macos") {
    "cmd-["
} else {
    "alt-left"
};
const FORWARD: &str = if cfg!(target_os = "macos") {
    "cmd-]"
} else {
    "alt-right"
};

/// Discord's shortcuts. Text inputs bind some of the same keys (to add
/// cursors, jump words or move to the line end); Discord's meaning wins
/// there too, so those are bound again in the `Input` context, which
/// takes precedence as the later binding.
pub fn bind_keys(cx: &mut App) {
    let input = Some("Input");
    cx.bind_keys([
        // The later binding is the one shown in Settings → Keybinds.
        KeyBinding::new(primary!("t"), ToggleQuickSwitcher, None),
        KeyBinding::new(primary!("k"), ToggleQuickSwitcher, None),
        KeyBinding::new("alt-up", PreviousChannel, None),
        KeyBinding::new("alt-down", NextChannel, None),
        KeyBinding::new("alt-shift-up", PreviousUnreadChannel, None),
        KeyBinding::new("alt-shift-up", PreviousUnreadChannel, input),
        KeyBinding::new("alt-shift-down", NextUnreadChannel, None),
        KeyBinding::new("alt-shift-down", NextUnreadChannel, input),
        KeyBinding::new(primary!("shift-alt-up"), PreviousMentionChannel, None),
        KeyBinding::new(primary!("shift-alt-down"), NextMentionChannel, None),
        KeyBinding::new(primary!("alt-up"), PreviousServer, None),
        KeyBinding::new(primary!("alt-up"), PreviousServer, input),
        KeyBinding::new(primary!("alt-down"), NextServer, None),
        KeyBinding::new(primary!("alt-down"), NextServer, input),
        KeyBinding::new(BACK, NavigateBack, None),
        KeyBinding::new(BACK, NavigateBack, input),
        KeyBinding::new(FORWARD, NavigateForward, None),
        KeyBinding::new(FORWARD, NavigateForward, input),
        KeyBinding::new(primary!("i"), ToggleInbox, None),
        KeyBinding::new(primary!("p"), TogglePins, None),
        KeyBinding::new(primary!("u"), ToggleMemberList, None),
        KeyBinding::new(primary!("shift-m"), ToggleMute, None),
        KeyBinding::new(primary!("shift-d"), ToggleDeafen, None),
        KeyBinding::new("shift-escape", MarkServerRead, None),
        KeyBinding::new("shift-pageup", JumpToOldestUnread, None),
        KeyBinding::new(primary!("shift-u"), UploadFile, None),
        KeyBinding::new(primary!("e"), OpenEmojiPicker, None),
        KeyBinding::new(primary!("e"), OpenEmojiPicker, input),
        KeyBinding::new(primary!("alt-a"), ReturnToCall, None),
        KeyBinding::new(primary!("'"), StartCall, None),
        KeyBinding::new(primary!("shift-h"), OpenHelp, None),
        KeyBinding::new(primary!("/"), ShowShortcuts, None),
        KeyBinding::new(primary!(","), OpenSettings, None),
        KeyBinding::new(primary!("q"), Quit, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
}

#[cfg(test)]
mod tests {
    #[test]
    fn bindings_parse() {
        for binding in [
            primary!("k"),
            primary!(","),
            primary!("shift-alt-up"),
            primary!("'"),
            primary!("/"),
            "alt-up",
            "alt-shift-down",
            "shift-escape",
            super::BACK,
            super::FORWARD,
        ] {
            assert!(gpui_kit::Keystroke::parse(binding).is_ok(), "{binding}");
        }
    }
}
