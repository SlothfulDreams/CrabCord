//! Application-wide actions and their default key bindings.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, Unbind, actions};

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
        /// Opens user settings at Voice & Video.
        OpenVoiceSettings,
        /// Turns Streamer Mode on or off (no key until you choose one).
        ToggleStreamerMode,
        /// Replaces a misspelled word with the first correction offered.
        UseSuggestion1,
        UseSuggestion2,
        UseSuggestion3,
        UseSuggestion4,
        UseSuggestion5,
        /// Stops marking a word as misspelled.
        AddToDictionary,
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
pub fn bind_keys(overrides: &BTreeMap<String, String>, cx: &mut App) {
    cx.bind_keys(defaults());
    for (name, keys) in overrides {
        match cx.build_action(name, None) {
            Ok(action) => rebind(action.as_ref(), Some(keys), cx),
            Err(err) => tracing::warn!("ignoring the shortcut for {name}: {err}"),
        }
    }
    cx.on_action(|_: &Quit, cx| cx.quit());
}

/// Replaces every key bound to `action` with `keys`, or puts Discord's
/// default back when `keys` is None. The new key works while typing too.
pub fn rebind(action: &dyn Action, keys: Option<&str>, cx: &mut App) {
    let os = cx.platform_info().os;
    let current: Vec<String> = cx
        .key_bindings()
        .borrow()
        .bindings_for_action(action)
        .filter_map(|binding| match binding.keystrokes() {
            [key] => Some(key.inner().unparse(os)),
            _ => None,
        })
        .collect();
    let name = action.name();
    let mut bindings = Vec::new();
    for key in current {
        match KeyBinding::load(&key, Box::new(Unbind(name.into())), None, false, None, cx) {
            Ok(unbind) => bindings.push(unbind),
            Err(err) => tracing::warn!("couldn't unbind {key}: {err}"),
        }
    }
    match keys {
        Some(keys) => {
            let input = KeyBindingContextPredicate::parse("Input").ok().map(Rc::new);
            for context in [None, input] {
                match KeyBinding::load(keys, action.boxed_clone(), context, false, None, cx) {
                    Ok(binding) => bindings.push(binding),
                    Err(err) => tracing::warn!("couldn't bind {keys}: {err}"),
                }
            }
        }
        None => bindings.extend(defaults().into_iter().filter(|b| b.action().name() == name)),
    }
    cx.bind_keys(bindings);
}

/// Whether `keystroke` can be a shortcut: it needs Ctrl, Alt or Cmd, or to
/// be a function key, so typing never sets one off.
pub fn usable_shortcut(keystroke: &Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    let function_key = keystroke
        .key
        .strip_prefix('f')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    modifiers.control || modifiers.alt || modifiers.platform || function_key
}

fn defaults() -> Vec<KeyBinding> {
    let input = Some("Input");
    vec![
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
    ]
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

    #[test]
    fn shortcuts_need_a_modifier_or_function_key() {
        let usable = |keys| {
            super::usable_shortcut(&gpui_kit::Keystroke::parse(keys).expect("valid keystroke"))
        };
        assert!(usable("ctrl-m"));
        assert!(usable("alt-shift-x"));
        assert!(usable("f5"));
        assert!(!usable("m"));
        assert!(!usable("shift-m"));
        assert!(!usable("f"));
    }
}
