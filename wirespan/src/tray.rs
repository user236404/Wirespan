// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! v2.5.0 — System tray indicator for run-in-background mode.
//!
//! Wires a `ksni`-backed StatusNotifierItem when the `run-in-background`
//! GSetting is on, so closing the window doesn't make the app vanish
//! invisibly. The tray icon shows up wherever the desktop hosts an SNI
//! tray (KDE / XFCE / Cinnamon / MATE natively; GNOME via the
//! AppIndicator extension). Left-click = `Application::activate()` (i.e.
//! re-summon the existing window via the same path the dock icon uses
//! in `main.rs build_ui`); right-click menu = "Show wirespan" / "Quit
//! wirespan". Quit goes through `gio::Application::quit()` which bypasses
//! our `connect_close_request` hide-instead-of-quit branch — that's the
//! whole point of the menu item.
//!
//! Lifecycle: the tray runs whenever `run-in-background` is enabled,
//! regardless of window-visibility state. Flip the GSetting off and the
//! handle's `shutdown()` is called; flip it on and a fresh service
//! spawns. Initial start at app startup reads the current GSetting
//! value.
//!
//! The `ksni::TrayService` runs on its own tokio runtime thread inside
//! ksni's worker. Menu callbacks fire there, so we use a
//! `tokio::sync::mpsc` channel to deliver `TrayAction`s back to the GTK
//! main thread, where a `glib::spawn_future_local` task awaits and
//! dispatches.

use gtk::gdk_pixbuf::{InterpType, PixbufLoader};
use gtk::glib;
use gtk::prelude::*;
use ksni::menu::StandardItem;
use ksni::{MenuItem, Tray, TrayMethods};
use std::cell::RefCell;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy)]
enum TrayAction {
    Show,
    Quit,
}

struct WirespanTray {
    tx: tokio::sync::mpsc::UnboundedSender<TrayAction>,
    /// Pre-decoded ARGB32 pixmaps, one entry per resolution. SNI hosts
    /// pick the closest size to their tray slot. Empty when decoding
    /// failed (we still install `icon_name` so themable hosts have a
    /// fallback). v2.6.6.
    icons: Vec<ksni::Icon>,
    /// Hicolor-structured directory containing
    /// `hicolor/<size>/apps/<icon_name>.png`. Reported via
    /// `Tray::icon_theme_path` so the GNOME AppIndicator extension —
    /// which mostly ignores `icon_pixmap` and resolves through GTK's
    /// icon theme — picks up our PNGs without needing the SVG to be
    /// installed system-wide. Empty string when the install failed
    /// (silently falls back to the host's icon-theme search path).
    /// v2.6.7.
    icon_theme_path: String,
    /// The unread total, for the tooltip (`launcher.rs` sends it).
    unread: u32,
}

/// The tooltip's line: the unread total, as the status bar words it.
fn unread_tooltip(unread: u32) -> String {
    if unread == 0 {
        "No unread articles".to_string()
    } else {
        format!("{unread} unread")
    }
}

impl Tray for WirespanTray {
    fn title(&self) -> String {
        "Wirespan".into()
    }

    fn id(&self) -> String {
        crate::preferences::APP_ID.into()
    }

    fn icon_name(&self) -> String {
        // Resolves against the system icon theme. Works for installed
        // builds (Flatpak / `meson install`) where the SVG at
        // `data/icons/hicolor/scalable/apps/` lands in the runtime's
        // theme dir. Pre-v2.6.6 dev builds fell back to the SNI host's
        // placeholder here; v2.6.6 also implements `icon_pixmap` below
        // with bytes embedded at compile time, so the tray icon
        // renders correctly regardless of install state.
        crate::preferences::APP_ID.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }

    fn icon_theme_path(&self) -> String {
        self.icon_theme_path.clone()
    }

    /// The unread count on hover, where NetNewsWire shows it on its
    /// dock badge.
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Wirespan".into(),
            description: unread_tooltip(self.unread),
            ..Default::default()
        }
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Communications
    }

    fn status(&self) -> ksni::Status {
        ksni::Status::Active
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayAction::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Show Wirespan".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayAction::Show);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit Wirespan".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

thread_local! {
    /// Active service handle. `None` when run-in-background is off (no
    /// tray showing). Lives on the GTK main thread; the inner
    /// `ksni::Handle` is `Send` but we don't need to share it — start /
    /// stop calls happen exclusively here.
    static TRAY_HANDLE: RefCell<Option<ksni::Handle<WirespanTray>>> =
        const { RefCell::new(None) };
    /// Set when `stop_service` fires while the spawn is still in flight
    /// (no handle to shut down yet); the arriving handle honors it.
    static TRAY_STOP_PENDING: RefCell<bool> = const { RefCell::new(false) };
    /// The unread total, for a tray that starts later.
    static UNREAD_TOTAL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The unread total changed: put it in the tooltip.
pub fn set_unread_total(total: u32) {
    if UNREAD_TOTAL.with(|cell| cell.replace(total)) == total {
        return;
    }
    let Some(handle) = TRAY_HANDLE.with(|cell| cell.borrow().clone()) else {
        return;
    };
    // `update` talks to the tray's service task: off the GTK thread.
    crate::spawn_on_runtime(async move {
        handle.update(|tray| tray.unread = total).await;
    });
}

/// Wire the tray: install the GSetting change listener, start the
/// service if run-in-background is currently on, and attach the
/// receiver loop that dispatches `TrayAction`s to the GTK main thread.
/// Call once from `main.rs build_ui` after the application is built.
pub fn wire(app: &gtk::Application) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<TrayAction>();

    // Receiver loop on the GTK main thread.
    let app_for_loop = app.clone();
    glib::spawn_future_local(receive_loop(rx, app_for_loop));

    let Some(settings) = crate::preferences::settings() else {
        // Schema not installed (dev env without `glib-compile-schemas`).
        // Tray simply won't fire — the app still works.
        return;
    };

    if crate::preferences::run_in_background(&settings) {
        start_service(tx.clone());
    }

    let tx_for_changes = tx.clone();
    settings.connect_changed(
        Some(crate::preferences::keys::RUN_IN_BACKGROUND),
        move |s, _| {
            if crate::preferences::run_in_background(s) {
                start_service(tx_for_changes.clone());
            } else {
                stop_service();
            }
        },
    );
}

async fn receive_loop(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<TrayAction>,
    app: gtk::Application,
) {
    while let Some(action) = rx.recv().await {
        match action {
            TrayAction::Show => {
                // v2.6.3: log RSS at the tray re-summon path so the
                // overnight diagnostic timeline shows tray activations.
                let (rss_mb, peak_mb) = crate::read_memory_mb();
                tracing::info!(rss_mb, peak_mb, "diag: tray Show");
                // Same path the dock-icon click takes (Phase 17 D-Bus
                // re-summon). build_ui will find the existing window
                // and `present()` it, or build a new one if the user
                // ran the binary without one.
                app.activate();
            }
            TrayAction::Quit => {
                // v2.6.3: terminal RSS snapshot (the at-exit summary in
                // main.rs reports VmHWM; this captures the live VmRSS
                // at the user-visible click moment).
                let (rss_mb, peak_mb) = crate::read_memory_mb();
                tracing::info!(rss_mb, peak_mb, "diag: tray Quit");
                // gio::Application::quit() ends the main loop without
                // firing connect_close_request, so the run-in-background
                // hide-instead-of-quit branch is bypassed cleanly.
                stop_service();
                app.quit();
            }
        }
    }
}

fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

fn start_service(tx: tokio::sync::mpsc::UnboundedSender<TrayAction>) {
    TRAY_HANDLE.with(|cell| {
        if cell.borrow().is_some() {
            // Already running — flip-on-while-on is a no-op.
            return;
        }
        // A flip-off that lands while the spawn is still in flight must
        // not leave a fresh handle running: remember the request and
        // honor it when the handle arrives.
        TRAY_STOP_PENDING.with(|p| *p.borrow_mut() = false);
        let icons = cached_icons();
        let icon_theme_path = cached_icon_theme_path().unwrap_or_default();
        let tray = WirespanTray {
            tx,
            icons,
            icon_theme_path,
            unread: UNREAD_TOTAL.with(std::cell::Cell::get),
        };
        // ksni's `spawn` consumes the tray and yields a Handle on the
        // current Tokio runtime (the global one we install in `main`),
        // and it talks to the session bus on the way. The call site is
        // the GTK thread, so the spawn runs on the runtime via
        // `spawn_on_runtime` and the handle comes back through a
        // oneshot: `block_on_runtime` here would park the UI on those
        // DBus round-trips, against the runtime helper's own contract.
        // Trade-off, recorded: between this call and the handle landing
        // on the GTK thread, `stop_service` sees no handle — hence the
        // stop-pending flag above.
        let (handle_tx, handle_rx) = tokio::sync::oneshot::channel();
        crate::spawn_on_runtime(async move {
            // A Flatpak may not own the name a tray icon usually takes on the
            // session bus. The icon registers without it there.
            let result = tray.disable_dbus_name(in_flatpak()).spawn().await;
            let _ = handle_tx.send(result);
        });
        glib::spawn_future_local(async move {
            let handle = match handle_rx.await {
                Ok(Ok(handle)) => handle,
                Ok(Err(e)) => {
                    tracing::warn!(?e, "ksni tray spawn failed; sys-tray disabled");
                    return;
                }
                Err(_) => {
                    tracing::warn!("tray spawn task dropped its handle channel");
                    return;
                }
            };
            let stop_requested = TRAY_STOP_PENDING.with(|p| p.replace(false));
            if stop_requested {
                handle.shutdown();
                return;
            }
            TRAY_HANDLE.with(|cell| *cell.borrow_mut() = Some(handle));
        });
    });
}

/// The app icon at one size, the same file the system-wide install puts
/// into hicolor.
macro_rules! icon_png {
    ($size:literal) => {
        (
            $size,
            include_bytes!(concat!(
                "../../data/icons/hicolor/",
                $size,
                "x",
                $size,
                "/apps/io.github.user236404.Wirespan.png"
            )) as &[u8],
        )
    };
}

/// Every size there is. 48 pixels and less are simplified drawings, which
/// stay legible in a tray; a bigger one scaled down doesn't.
const ICON_PNGS: [(i32, &[u8]); 7] = [
    icon_png!(16),
    icon_png!(22),
    icon_png!(24),
    icon_png!(32),
    icon_png!(48),
    icon_png!(256),
    icon_png!(512),
];

/// The pixel sizes a tray gets: up to 64 at a scale of 2.
const PIXMAP_SIZES: [i32; 6] = [22, 24, 32, 48, 64, 128];

/// The smallest file that covers `size` pixels.
fn png_for(size: i32) -> &'static [u8] {
    let covers = ICON_PNGS.iter().find(|(px, _)| *px >= size);
    covers.unwrap_or(&ICON_PNGS[ICON_PNGS.len() - 1]).1
}

/// The icon as pixels, made once per process. ksni asks for a copy on
/// every update (each change of the unread count) and hosts read it over
/// D-Bus, so it is made small: at 256 and 512 pixels it took 1.3 MB each
/// time.
///
/// Returns an empty Vec on decode failure; the SNI host falls back to
/// `icon_name` lookup in that case (works for installed builds).
fn cached_icons() -> Vec<ksni::Icon> {
    static ICONS: OnceLock<Vec<ksni::Icon>> = OnceLock::new();
    ICONS
        .get_or_init(|| {
            PIXMAP_SIZES
                .into_iter()
                .filter_map(|size| {
                    decode_icon(png_for(size), size)
                        .inspect_err(|e| {
                            tracing::warn!(size, error = %e, "tray icon decode failed");
                        })
                        .ok()
                })
                .collect()
        })
        .clone()
}

/// PNG → ARGB32 at `size` pixels. PixbufLoader gives RGBA bytes; the SNI
/// spec wants ARGB in network byte order.
fn decode_icon(png_bytes: &[u8], size: i32) -> Result<ksni::Icon, String> {
    let loader = PixbufLoader::with_type("png").map_err(|e| e.to_string())?;
    loader.write(png_bytes).map_err(|e| e.to_string())?;
    loader.close().map_err(|e| e.to_string())?;
    let pixbuf = loader
        .pixbuf()
        .and_then(|full| full.scale_simple(size, size, InterpType::Hyper))
        .ok_or("PixbufLoader returned no pixbuf")?;
    if !pixbuf.has_alpha() || pixbuf.bits_per_sample() != 8 {
        return Err("the icon isn't 8-bit RGBA".into());
    }
    let mut data = pixbuf.read_pixel_bytes().to_vec();
    for px in data.as_chunks_mut::<4>().0 {
        px.rotate_right(1);
    }
    Ok(ksni::Icon {
        width: size,
        height: size,
        data,
    })
}

/// v2.6.7: write the embedded PNGs to a hicolor-shaped directory and
/// return its path so `Tray::icon_theme_path` can hand it to the SNI
/// host. Cached once per process via `OnceLock`.
///
/// Why this exists despite `icon_pixmap` working in v2.6.6: the GNOME
/// AppIndicator Shell extension (the only way GNOME sees SNI tray
/// items) mostly **ignores** the `IconPixmap` D-Bus property and
/// resolves through GTK's icon theme using `IconName` + `IconThemePath`.
/// We hand it a private theme path containing our PNGs so the icon
/// renders correctly on GNOME without polluting the user's system
/// icon theme.
///
/// Layout:
///
/// ```text
///   $XDG_CACHE_HOME/wirespan/tray-icons/
///   └── hicolor/
///       ├── index.theme
///       ├── 16x16/apps/io.github.user236404.Wirespan.png
///       └── … one folder for each of `ICON_PNGS`
/// ```
///
/// Returns `None` (caller falls back to empty `icon_theme_path`) when
/// any I/O step fails — the SNI host then falls back to the system
/// icon-theme search path or our `icon_pixmap` payload.
fn cached_icon_theme_path() -> Option<String> {
    static THEME_PATH: OnceLock<Option<String>> = OnceLock::new();
    THEME_PATH.get_or_init(install_tray_icon_theme).clone()
}

fn install_tray_icon_theme() -> Option<String> {
    const ICON_NAME: &str = crate::preferences::APP_ID;
    // v2.6.8: GTK's IconTheme spec requires a per-theme `index.theme`
    // declaring which subdirs hold which size buckets. Without it,
    // `St.IconTheme.lookup_icon_for_scale` (the GNOME Shell wrapper
    // that AppIndicator drives — see `appIndicator.js _getIconData`)
    // can't enumerate our size subdirs and falls back to
    // the placeholder. `Hidden=true` keeps the theme out of any
    // user-facing theme picker; `Type=Fixed` says "this directory
    // holds icons at exactly this size" rather than threshold/scalable.
    let folders: Vec<String> = ICON_PNGS
        .iter()
        .map(|(size, _)| format!("{size}x{size}/apps"))
        .collect();
    let mut index_theme = format!(
        "[Icon Theme]\nName=Wirespan Tray\n\
         Comment=wirespan tray indicator icons (auto-generated; safe to delete)\n\
         Hidden=true\nDirectories={}\n",
        folders.join(",")
    );
    for ((size, _), folder) in ICON_PNGS.iter().zip(&folders) {
        index_theme.push_str(&format!(
            "\n[{folder}]\nSize={size}\nContext=Applications\nType=Fixed\n"
        ));
    }

    let base = match crate::paths::cache_dir() {
        Ok(p) => p.join("tray-icons"),
        Err(e) => {
            tracing::warn!(?e, "tray icon theme: cache_dir resolution failed");
            return None;
        }
    };
    let theme_root = base.join("hicolor");
    if let Err(e) = std::fs::create_dir_all(&theme_root) {
        tracing::warn!(?theme_root, ?e, "tray icon theme: create_dir_all failed");
        return None;
    }
    let index_path = theme_root.join("index.theme");
    let needs_index = match std::fs::read_to_string(&index_path) {
        Ok(existing) => existing != index_theme,
        Err(_) => true,
    };
    if needs_index && let Err(e) = std::fs::write(&index_path, &index_theme) {
        tracing::warn!(?index_path, ?e, "tray icon theme: index.theme write failed");
        return None;
    }

    for ((_, bytes), folder) in ICON_PNGS.iter().zip(&folders) {
        let dir = theme_root.join(folder);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!(?dir, ?e, "tray icon theme: create_dir_all failed");
            return None;
        }
        let path = dir.join(format!("{ICON_NAME}.png"));
        // An older version may have left its own icon here.
        let needs_write = std::fs::read(&path).map_or(true, |old| old != *bytes);
        if needs_write && let Err(e) = std::fs::write(&path, bytes) {
            tracing::warn!(?path, ?e, "tray icon theme: write failed");
            return None;
        }
    }
    Some(base.to_string_lossy().into_owned())
}

pub(crate) fn stop_service() {
    TRAY_HANDLE.with(|cell| {
        if let Some(handle) = cell.borrow_mut().take() {
            handle.shutdown();
        } else {
            // The spawn is still in flight; don't let it land running.
            TRAY_STOP_PENDING.with(|p| *p.borrow_mut() = true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_carries_the_unread_count() {
        assert_eq!(unread_tooltip(0), "No unread articles");
        assert_eq!(unread_tooltip(42), "42 unread");
    }

    /// Every file has the size its folder says, and a small tray gets a
    /// small drawing rather than a big one scaled down.
    #[test]
    fn each_size_has_its_own_file() {
        for (size, png) in ICON_PNGS {
            let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((side(16), side(20)), (size as u32, size as u32));
        }
        assert_eq!(png_for(24), ICON_PNGS[2].1);
        assert_eq!(png_for(64), ICON_PNGS[5].1);
        assert_eq!(png_for(4096), ICON_PNGS[6].1);
    }

    #[test]
    fn the_icon_is_sent_small_with_alpha_first() {
        let icons = cached_icons();
        let sizes: Vec<_> = icons.iter().map(|icon| (icon.width, icon.height)).collect();
        assert_eq!(sizes, PIXMAP_SIZES.map(|size| (size, size)));
        for icon in icons {
            assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
            // A see-through corner and a solid centre.
            assert_eq!(icon.data[0], 0);
            let centre = (icon.height / 2 * icon.width + icon.width / 2) as usize * 4;
            assert_eq!(icon.data[centre], 255);
        }
    }
}
