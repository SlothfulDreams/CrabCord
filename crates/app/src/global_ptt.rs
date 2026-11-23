//! Push-to-talk that works while CrabCord isn't focused. Wayland has no
//! global key grabs, so there it goes through the XDG GlobalShortcuts
//! portal (the compositor binds the key; backtick is suggested). Elsewhere
//! the backtick key is registered as a global hotkey.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Once, PoisonError};

use crabcord_voice::audio::AudioControl;

/// Holds push-to-talk open system-wide until dropped.
pub struct GlobalPtt {
    _backend: Backend,
}

enum Backend {
    /// Dropping the sender tells the portal task to close its session.
    #[cfg(target_os = "linux")]
    Portal(
        #[expect(dead_code, reason = "held for its Drop, which ends the session")]
        tokio::sync::oneshot::Sender<()>,
    ),
    Hotkey(#[expect(dead_code, reason = "held for its Drop, which unregisters the key")] Hotkey),
}

impl GlobalPtt {
    /// Starts listening; call on the main thread. None when no global
    /// shortcut could be set up, in which case push-to-talk still works
    /// while CrabCord is focused.
    pub fn start(control: Arc<AudioControl>) -> Option<Self> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let (stop, stopped) = tokio::sync::oneshot::channel();
            crate::session::runtime().spawn(portal::listen(control, stopped));
            return Some(Self {
                _backend: Backend::Portal(stop),
            });
        }
        Hotkey::register(control)
            .inspect_err(|err| tracing::warn!("global push-to-talk unavailable: {err}"))
            .ok()
            .map(|hotkey| Self {
                _backend: Backend::Hotkey(hotkey),
            })
    }
}

/// The backtick key held globally. Its presses and releases reach the
/// [`AudioControl`] in [`HOTKEY_TARGET`] through one forwarding thread.
struct Hotkey {
    manager: global_hotkey::GlobalHotKeyManager,
    hotkey: global_hotkey::hotkey::HotKey,
}

/// The registered hotkey's ID and the control it drives.
static HOTKEY_TARGET: Mutex<Option<(u32, Arc<AudioControl>)>> = Mutex::new(None);

impl Hotkey {
    fn register(control: Arc<AudioControl>) -> Result<Self, global_hotkey::Error> {
        use global_hotkey::hotkey::{Code, HotKey};
        use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

        static FORWARDER: Once = Once::new();
        let manager = GlobalHotKeyManager::new()?;
        let hotkey = HotKey::new(None, Code::Backquote);
        manager.register(hotkey)?;
        *HOTKEY_TARGET.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((hotkey.id(), control));
        FORWARDER.call_once(|| {
            std::thread::Builder::new()
                .name("crabcord-ptt".into())
                .spawn(|| {
                    for event in GlobalHotKeyEvent::receiver() {
                        let target = HOTKEY_TARGET.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some((id, control)) = target.as_ref()
                            && *id == event.id
                        {
                            let held = event.state == HotKeyState::Pressed;
                            control.ptt_active.store(held, Ordering::Relaxed);
                        }
                    }
                })
                .inspect_err(|err| tracing::warn!("push-to-talk thread failed: {err}"))
                .ok();
        });
        Ok(Self { manager, hotkey })
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        if let Err(err) = self.manager.unregister(self.hotkey) {
            tracing::warn!("couldn't release the push-to-talk key: {err}");
        }
        *HOTKEY_TARGET.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(target_os = "linux")]
mod portal {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use ashpd::desktop::CreateSessionOptions;
    use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
    use crabcord_voice::audio::AudioControl;
    use futures_util::StreamExt as _;
    use tokio::sync::oneshot;

    const SHORTCUT: &str = "push-to-talk";

    pub async fn listen(control: Arc<AudioControl>, stopped: oneshot::Receiver<()>) {
        if let Err(err) = run(control, stopped).await {
            tracing::warn!("global push-to-talk unavailable: {err}");
        }
    }

    /// CrabCord's ID with desktop portals, which won't serve an
    /// unsandboxed app that hasn't named itself.
    const APP_ID: &str = "io.github.slothfuldreams.crabcord";

    async fn run(
        control: Arc<AudioControl>,
        mut stopped: oneshot::Receiver<()>,
    ) -> ashpd::Result<()> {
        // A connection of its own: the app ID has to be registered before
        // any other portal call on it, and GPUI already uses the shared one.
        let connection = ashpd::zbus::Connection::session().await?;
        let app_id = APP_ID.parse()?;
        ashpd::register_host_app_with_connection(connection.clone(), app_id).await?;
        let portal = GlobalShortcuts::with_connection(connection).await?;
        let session = portal
            .create_session(CreateSessionOptions::default())
            .await?;
        let shortcut = NewShortcut::new(SHORTCUT, "Push to talk").preferred_trigger("grave");
        portal
            .bind_shortcuts(&session, &[shortcut], None, BindShortcutsOptions::default())
            .await?
            .response()?;
        let mut pressed = portal.receive_activated().await?;
        let mut released = portal.receive_deactivated().await?;
        loop {
            tokio::select! {
                Some(event) = pressed.next() => if event.shortcut_id() == SHORTCUT {
                    control.ptt_active.store(true, Ordering::Relaxed);
                },
                Some(event) = released.next() => if event.shortcut_id() == SHORTCUT {
                    control.ptt_active.store(false, Ordering::Relaxed);
                },
                // Push-to-talk was turned off: unbind the shortcut.
                _ = &mut stopped => {
                    control.ptt_active.store(false, Ordering::Relaxed);
                    return session.close().await;
                }
                else => return Ok(()),
            }
        }
    }
}
