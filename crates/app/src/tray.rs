//! The tray icon, and the unread count on it and on the taskbar or Dock.
//!
//! On Linux the icon goes over D-Bus as a StatusNotifierItem, which KDE,
//! waybar and GNOME's AppIndicator extension show, and the count also goes
//! to docks that read Unity's launcher entries (KDE's, Dash to Dock). On
//! Windows it's a notification-area icon, with a red badge on the taskbar
//! button; on macOS a menu bar icon, with the count on the Dock icon.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::App;

/// What the tray asks of the app.
enum Request {
    Show,
    Quit,
}

/// Whether a tray is showing the icon, so closing the window leaves
/// a way back.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// The count last shown.
static UNREAD: AtomicU32 = AtomicU32::new(0);

/// The icon's size in pixels.
const ICON_SIZE: u32 = 64;

/// The app's icon with a red dot when there's something unread, as
/// straight (not premultiplied) RGBA.
fn icon_rgba(dot: bool) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    let svg = usvg::Tree::from_data(
        include_bytes!("../../../packaging/icon.svg"),
        &usvg::Options::default(),
    )
    .ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(ICON_SIZE, ICON_SIZE)?;
    let scale = ICON_SIZE as f32 / svg.size().width().max(svg.size().height());
    resvg::render(
        &svg,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    if dot {
        let size = ICON_SIZE as f32;
        // Red, ringed in white to stand out from the orange.
        for (radius, color) in [(0.24, [0xff; 3]), (0.18, [0xf2, 0x3f, 0x43])] {
            let Some(circle) =
                tiny_skia::PathBuilder::from_circle(size * 0.76, size * 0.24, size * radius)
            else {
                continue;
            };
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(color[0], color[1], color[2], 0xff);
            pixmap.fill_path(
                &circle,
                &paint,
                tiny_skia::FillRule::Winding,
                tiny_skia::Transform::identity(),
                None,
            );
        }
    }
    Some(
        pixmap
            .pixels()
            .iter()
            .flat_map(|p| {
                let p = p.demultiply();
                [p.red(), p.green(), p.blue(), p.alpha()]
            })
            .collect(),
    )
}

/// The icon's tooltip line under "CrabCord".
fn describe(unread: u32) -> String {
    match unread {
        0 => String::new(),
        1 => "1 unread mention".into(),
        n => format!("{n} unread mentions"),
    }
}

/// Shows the tray icon. Clicking it brings the window back with `show`.
pub fn start(show: fn(&mut App), cx: &mut App) {
    let (requests, mut asked) = mpsc::unbounded();
    platform::start(requests, UNREAD.load(Ordering::Relaxed), cx);
    cx.spawn(async move |cx| {
        while let Some(request) = asked.next().await {
            cx.update(|cx| match request {
                Request::Show => show(cx),
                Request::Quit => cx.quit(),
            });
        }
    })
    .detach();
}

/// Whether the tray icon is up, so the window can close into it.
pub fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Puts `unread` mentions on the tray icon and the taskbar or Dock.
pub fn set_unread(unread: u32, cx: &mut App) {
    if UNREAD.swap(unread, Ordering::Relaxed) != unread {
        platform::set_unread(unread, cx);
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering;

    use futures::channel::mpsc::UnboundedSender;
    use gpui_kit::App;
    use ksni::TrayMethods as _;

    use super::{ICON_SIZE, Request, SHOWN, describe, icon_rgba};

    static HANDLE: OnceLock<ksni::Handle<Tray>> = OnceLock::new();

    struct Tray {
        unread: u32,
        requests: UnboundedSender<Request>,
    }

    impl ksni::Tray for Tray {
        fn id(&self) -> String {
            "crabcord".into()
        }

        fn title(&self) -> String {
            "CrabCord".into()
        }

        fn icon_name(&self) -> String {
            String::new()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            // The tray wants ARGB.
            icon_rgba(self.unread > 0)
                .map(|rgba| ksni::Icon {
                    width: ICON_SIZE as i32,
                    height: ICON_SIZE as i32,
                    data: rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .flat_map(|&[r, g, b, a]| [a, r, g, b])
                        .collect(),
                })
                .into_iter()
                .collect()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: "CrabCord".into(),
                description: describe(self.unread),
                ..Default::default()
            }
        }

        fn activate(&mut self, _: i32, _: i32) {
            self.requests.unbounded_send(Request::Show).ok();
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::{MenuItem, StandardItem};
            vec![
                StandardItem {
                    label: "Open CrabCord".into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.requests.unbounded_send(Request::Show).ok();
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit CrabCord".into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.requests.unbounded_send(Request::Quit).ok();
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }

        fn watcher_online(&self) {
            SHOWN.store(true, Ordering::Relaxed);
        }

        fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
            SHOWN.store(false, Ordering::Relaxed);
            // Keep going: it shows again if a tray comes back.
            true
        }
    }

    pub(super) fn start(requests: UnboundedSender<Request>, unread: u32, _: &mut App) {
        let tray = Tray { unread, requests };
        crate::session::runtime().spawn(async move {
            match tray.spawn().await {
                Ok(handle) => {
                    SHOWN.store(true, Ordering::Relaxed);
                    HANDLE.set(handle).ok();
                }
                Err(err) => tracing::info!("no tray icon: {err}"),
            }
        });
    }

    pub(super) fn set_unread(unread: u32, _: &mut App) {
        crate::session::runtime().spawn(async move {
            if let Some(handle) = HANDLE.get() {
                handle.update(|tray| tray.unread = unread).await;
            }
            if let Err(err) = launcher_count(unread).await {
                tracing::debug!("couldn't badge the launcher: {err}");
            }
        });
    }

    /// Tells docks and taskbars the count, through Unity's launcher entry.
    async fn launcher_count(count: u32) -> zbus::Result<()> {
        static BUS: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();
        let bus = BUS.get_or_try_init(zbus::Connection::session).await?;
        let properties: HashMap<&str, zbus::zvariant::Value> = HashMap::from([
            ("count", i64::from(count).into()),
            ("count-visible", (count > 0).into()),
        ]);
        bus.emit_signal(
            None::<()>,
            "/com/canonical/unity/launcherentry/crabcord",
            "com.canonical.Unity.LauncherEntry",
            "Update",
            &(
                "application://io.github.slothfuldreams.crabcord.desktop",
                properties,
            ),
        )
        .await
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use std::sync::atomic::Ordering;

    use futures::channel::mpsc::UnboundedSender;
    use gpui_kit::{App, Global};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use super::{ICON_SIZE, Request, SHOWN, describe, icon_rgba};

    /// The icon, kept on the main thread for as long as the app runs.
    struct Shown(TrayIcon);

    impl Global for Shown {}

    fn icon(unread: u32) -> Option<Icon> {
        Icon::from_rgba(icon_rgba(unread > 0)?, ICON_SIZE, ICON_SIZE).ok()
    }

    fn tooltip(unread: u32) -> String {
        match describe(unread) {
            line if line.is_empty() => "CrabCord".to_owned(),
            line => format!("CrabCord: {line}"),
        }
    }

    pub(super) fn start(requests: UnboundedSender<Request>, unread: u32, cx: &mut App) {
        let menu = Menu::new();
        let open = MenuItem::with_id("open", "Open CrabCord", true, None);
        let quit = MenuItem::with_id("quit", "Quit CrabCord", true, None);
        if let Err(err) = menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit]) {
            tracing::warn!("couldn't make the tray menu: {err}");
        }
        let mut builder = TrayIconBuilder::new()
            .with_tooltip(tooltip(unread))
            .with_menu(Box::new(menu))
            // A click brings the window back; the menu is on right click.
            .with_menu_on_left_click(false);
        if let Some(icon) = icon(unread) {
            builder = builder.with_icon(icon);
        }
        match builder.build() {
            Ok(tray) => {
                SHOWN.store(true, Ordering::Relaxed);
                cx.set_global(Shown(tray));
            }
            Err(err) => {
                tracing::info!("no tray icon: {err}");
                return;
            }
        }
        let clicks = requests.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                clicks.unbounded_send(Request::Show).ok();
            }
        }));
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let request = match event.id.0.as_str() {
                "open" => Request::Show,
                "quit" => Request::Quit,
                _ => return,
            };
            requests.unbounded_send(request).ok();
        }));
    }

    pub(super) fn set_unread(unread: u32, cx: &mut App) {
        if let Some(Shown(tray)) = cx.try_global::<Shown>() {
            if let Err(err) = tray.set_icon(icon(unread)) {
                tracing::debug!("couldn't update the tray icon: {err}");
            }
            tray.set_tooltip(Some(tooltip(unread))).ok();
        }
        #[cfg(target_os = "macos")]
        dock_badge(unread);
        #[cfg(windows)]
        taskbar_badge(unread, cx);
    }

    /// A red dot on each window's taskbar button, or none.
    #[cfg(windows)]
    fn taskbar_badge(unread: u32, cx: &mut App) {
        let windows = cx.windows();
        // Not while a window is busy: this runs from the app's updates.
        cx.defer(move |cx| {
            for handle in windows {
                handle
                    .update(cx, |_, window, _| set_overlay(window, unread))
                    .ok();
            }
        });
    }

    #[cfg(windows)]
    fn set_overlay(window: &gpui_kit::Window, unread: u32) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
        use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
        use windows::core::HSTRING;
        // The trait's handle, not GPUI's own `window_handle`.
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
        // SAFETY: GPUI set up COM on this, the UI thread; the taskbar
        // object lives only for this call.
        let taskbar: windows::core::Result<ITaskbarList3> =
            unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) };
        let Ok(taskbar) = taskbar else {
            return;
        };
        // SAFETY: as above.
        if unsafe { taskbar.HrInit() }.is_err() {
            return;
        }
        let icon = if unread > 0 { badge_icon() } else { None };
        let description = HSTRING::from(describe(unread));
        // SAFETY: `hwnd` is this window's; a null icon removes the badge,
        // and the taskbar copies the icon, so it's destroyed after.
        unsafe {
            taskbar
                .SetOverlayIcon(hwnd, icon.unwrap_or(HICON::default()), &description)
                .ok();
            if let Some(icon) = icon {
                DestroyIcon(icon).ok();
            }
        }
    }

    /// The badge: a red dot, 16 pixels square.
    #[cfg(windows)]
    fn badge_icon() -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
        use resvg::tiny_skia;
        use windows::Win32::UI::WindowsAndMessaging::CreateIcon;
        const SIZE: u32 = 16;
        let mut pixmap = tiny_skia::Pixmap::new(SIZE, SIZE)?;
        let half = SIZE as f32 / 2.0;
        let circle = tiny_skia::PathBuilder::from_circle(half, half, half)?;
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(0xf2, 0x3f, 0x43, 0xff);
        paint.anti_alias = true;
        pixmap.fill_path(
            &circle,
            &paint,
            tiny_skia::FillRule::Winding,
            tiny_skia::Transform::identity(),
            None,
        );
        // Icons want BGRA rows from the top, and a mask (unused with alpha).
        let colour: Vec<u8> = pixmap
            .pixels()
            .iter()
            .flat_map(|p| {
                let p = p.demultiply();
                [p.blue(), p.green(), p.red(), p.alpha()]
            })
            .collect();
        let mask = vec![0_u8; (SIZE * SIZE / 8) as usize];
        // SAFETY: both buffers are the size a 16 by 16, 32-bit icon needs.
        unsafe {
            CreateIcon(
                None,
                SIZE as i32,
                SIZE as i32,
                1,
                32,
                mask.as_ptr(),
                colour.as_ptr(),
            )
        }
        .ok()
    }

    /// The count on the Dock icon, or none.
    #[cfg(target_os = "macos")]
    fn dock_badge(unread: u32) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSApplication;
        use objc2_foundation::NSString;
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let label = (unread > 0).then(|| NSString::from_str(&unread.to_string()));
        NSApplication::sharedApplication(main_thread)
            .dockTile()
            .setBadgeLabel(label.as_deref());
    }
}
