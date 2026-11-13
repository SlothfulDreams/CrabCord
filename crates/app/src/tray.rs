//! The tray icon, and the unread count on it and the taskbar (Linux).
//!
//! The icon goes over D-Bus as a StatusNotifierItem, which KDE, waybar and
//! GNOME's AppIndicator extension show. The count also goes to docks and
//! taskbars that read Unity's launcher entries (KDE's, Dash to Dock).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::App;
use ksni::TrayMethods as _;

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

static HANDLE: OnceLock<ksni::Handle<Tray>> = OnceLock::new();

struct Tray {
    unread: u32,
    requests: mpsc::UnboundedSender<Request>,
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
        icon(self.unread > 0).into_iter().collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "CrabCord".into(),
            description: match self.unread {
                0 => String::new(),
                1 => "1 unread mention".into(),
                n => format!("{n} unread mentions"),
            },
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

/// The app's icon, 64 pixels square, with a red dot when there's
/// something unread, as ARGB.
fn icon(dot: bool) -> Option<ksni::Icon> {
    use resvg::{tiny_skia, usvg};
    const SIZE: u32 = 64;
    let svg = usvg::Tree::from_data(
        include_bytes!("../../../packaging/icon.svg"),
        &usvg::Options::default(),
    )
    .ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(SIZE, SIZE)?;
    let scale = SIZE as f32 / svg.size().width().max(svg.size().height());
    resvg::render(
        &svg,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    if dot {
        let size = SIZE as f32;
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
    // tiny-skia keeps premultiplied RGBA; the tray wants straight ARGB.
    let data = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let p = p.demultiply();
            [p.alpha(), p.red(), p.green(), p.blue()]
        })
        .collect();
    Some(ksni::Icon {
        width: SIZE as i32,
        height: SIZE as i32,
        data,
    })
}

/// Shows the tray icon. Clicking it brings the window back with `show`.
pub fn start(show: fn(&mut App), cx: &mut App) {
    let (requests, mut asked) = mpsc::unbounded();
    let tray = Tray {
        unread: UNREAD.load(Ordering::Relaxed),
        requests,
    };
    crate::session::runtime().spawn(async move {
        match tray.spawn().await {
            Ok(handle) => {
                SHOWN.store(true, Ordering::Relaxed);
                HANDLE.set(handle).ok();
            }
            Err(err) => tracing::info!("no tray icon: {err}"),
        }
    });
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

/// Puts `unread` mentions on the tray icon and the taskbar.
pub fn set_unread(unread: u32) {
    if UNREAD.swap(unread, Ordering::Relaxed) == unread {
        return;
    }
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
