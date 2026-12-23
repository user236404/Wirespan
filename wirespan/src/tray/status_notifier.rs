// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The tray icon on Linux: a `ksni`-backed StatusNotifierItem. It shows up
//! wherever the desktop hosts an SNI tray (KDE / XFCE / Cinnamon / MATE
//! natively; GNOME via the AppIndicator extension).
//!
//! ksni runs on the tokio runtime and calls the menu's callbacks there.

use gtk::gdk_pixbuf::{InterpType, PixbufLoader};
use gtk::glib;
use gtk::prelude::*;
use ksni::menu::StandardItem;
use ksni::{MenuItem, Tray, TrayMethods};
use std::cell::RefCell;
use std::sync::OnceLock;

use super::{Actions, ICON_PNGS, TrayAction, UNREAD_TOTAL, png_for, unread_tooltip};

struct WirespanTray {
    tx: Actions,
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
}

pub(super) fn set_unread(total: u32) {
    let Some(handle) = TRAY_HANDLE.with(|cell| cell.borrow().clone()) else {
        return;
    };
    // `update` talks to the tray's service task: off the GTK thread.
    crate::spawn_on_runtime(async move {
        handle.update(|tray| tray.unread = total).await;
    });
}

fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

pub(super) fn start_service(tx: Actions) {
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

/// The pixel sizes a tray gets: up to 64 at a scale of 2.
const PIXMAP_SIZES: [i32; 6] = [22, 24, 32, 48, 64, 128];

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

pub(super) fn stop_service() {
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
