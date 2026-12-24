// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

// A program with windows, which Windows gives no console of its own.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// v2.6.12: replace glibc malloc with mimalloc for the binary. The
// v2.6.11 SQLite WAL containment bounded the file→RSS contribution,
// but RSS still drifted up cycle-over-cycle due to glibc's per-thread
// arena retention — freed memory stays in the arena and never returns
// to the OS. mimalloc returns aggressively, typically 30–50% lower
// steady-state RSS on bursty workloads exactly like a refresh cycle.
// Global-allocator declarations affect the binary only; `wirespan-core`
// stays allocator-agnostic.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use gtk::glib;
use gtk::prelude::*;
use std::sync::Arc;
use tracing::{error, info, warn};
use tracing_subscriber::{EnvFilter, fmt};
use wirespan::database::accounts::Account;
use wirespan::{fonts, icons, paths, ui};

/// How long after the window opens `Account::maintain_storage` runs.
const STORAGE_MAINTENANCE_DELAY: std::time::Duration = std::time::Duration::from_secs(10);

fn main() -> glib::ExitCode {
    // v2.6.14: tune mimalloc's idle-page purge before its global heap
    // initializes. Default `MIMALLOC_PURGE_DELAY` is 1000 ms — pages
    // freed by the application sit in mimalloc's pools for a full
    // second before being decommitted. At 100 ms (10×) the OS reclaims
    // memory much faster after each refresh cycle, which is the cadence
    // we care about for the run-in-background long-session case.
    // `unsafe` because Rust 2024 marks `env::set_var` unsafe (it mutates
    // process-shared state without sync); we run before any thread is
    // spawned so this is fine. Skip if the user has already exported the
    // variable so a power user can tune higher / disable purging.
    tune_mimalloc();
    #[cfg(not(windows))]
    video_in_system_memory();
    #[cfg(windows)]
    if !wirespan::win32::start() {
        return glib::ExitCode::FAILURE;
    }
    init_tracing();

    // Point GSettings at our compiled schema dir before any gio call. Dev
    // builds rely on `build.rs` having run `glib-compile-schemas data/`;
    // installed builds (Flatpak in Phase 17) ignore this because the schema
    // ships in the runtime's prefix.
    ensure_schema_dir();

    // Install the library-wide Tokio runtime. Multi-thread flavor
    // because the refresher fans out per-feed fetches via tokio::spawn.
    //
    // **v2.6.18**: pin worker / blocking thread caps. Defaults are
    // `worker_threads = num_cpus` (8 on a typical Ryzen) and
    // `max_blocking_threads = 512`, both with a 10 s idle timeout —
    // tokio churns blocking-pool threads up and down on demand. The
    // v2.6.16 mimalloc dump caught this red-handed: a 143-second
    // stress test logged **143 thread heaps spawned**, ~one new
    // mimalloc per-thread heap per second. Each thread's heap holds
    // segment caches; abandoned heaps reabandon their segments
    // (5.2 K reabandons in that run) which mostly works but adds
    // variance to per-cycle RSS. Pinning to 4 worker + 8 blocking
    // caps the process at ~12 tokio threads steady-state. Worker
    // count of 4 is comfortably above our `REFRESH_PARALLELISM = 8`
    // semaphore (the per-feed pipeline is async, not CPU-bound, so
    // 4 workers can multiplex 8 in-flight tasks without trouble).
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .expect("Unable to create Tokio runtime");
    wirespan::init_runtime(rt);

    #[cfg(not(windows))]
    import_from_viaduct();

    if let Err(err) = paths::ensure_dirs() {
        error!(?err, "failed to create XDG directories; aborting");
        return glib::ExitCode::FAILURE;
    }
    if let Err(err) = fonts::install_bundled() {
        // Font install is best-effort — log but don't abort. Themes will
        // still render (browser falls back to system fonts when the bundled
        // ones aren't installed).
        tracing::warn!(?err, "failed to install bundled fonts");
    }
    if let Err(err) = icons::install_bundled() {
        // Icon install is best-effort — log but don't abort. The sidebar
        // falls back to theme-provided glyphs when the bundled ones aren't
        // installed.
        tracing::warn!(?err, "failed to install bundled icons");
    }
    // Register the bundled icon GResource (compiled in `build.rs`). The
    // Conservatory lesson: under an overridden XDG root or a theme that
    // ships none of the stock names, the header/pane buttons rendered
    // image-missing boxes because every theme search path was hidden.
    // The bundle backstops the fallthrough; a theme that carries a name
    // still wins, so kora-style setups render exactly as before.
    match gtk::gio::Resource::from_data(&glib::Bytes::from_static(
        include_bytes!(concat!(env!("OUT_DIR"), "/wirespan-icons.gresource")).as_slice(),
    )) {
        Ok(resource) => gtk::gio::resources_register(&resource),
        Err(err) => tracing::warn!(?err, "failed to load bundled icon resource"),
    }

    info!(version = env!("CARGO_PKG_VERSION"), "Starting wirespan");

    // Debug-mode periodic memory ticker (no-op outside --debug).
    wirespan::spawn_debug_memory_ticker();

    let app = gtk::Application::builder()
        .application_id(wirespan::preferences::APP_ID)
        // HANDLES_OPEN: the feed:/feeds: handler (desktop file MimeType)
        // delivers subscription URLs through GApplication::open, both at
        // first launch and to the running instance (DBusActivatable
        // routes the second invocation to the primary automatically).
        .flags(gtk::gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    // Strip our own `--debug` flag from argv before handing it to GTK —
    // GApplication parses argv itself and bails on unknown options.
    // `init_tracing` already pulled the flag's intent into the global
    // DEBUG_MODE atomic, so the filtered argv is fully equivalent.
    let args: Vec<String> = std::env::args().filter(|a| a != "--debug").collect();

    // Wirespan is already running (a second launch, or a feed link clicked
    // in the browser): hand it the arguments and stop. This has to come
    // before the databases, which the running instance has open; a second
    // launch used to clean them up behind its back.
    if let Err(err) = app.register(gtk::gio::Cancellable::NONE) {
        warn!(?err, "couldn't register the application");
    }
    if app.is_remote() {
        return app.run_with_args(&args);
    }

    let account = match wirespan::block_on_runtime(Account::open_signed_in()) {
        Ok(account) => Arc::new(account),
        Err(err) => {
            error!(?err, "failed to open the account; aborting");
            return glib::ExitCode::FAILURE;
        }
    };

    tracing::debug!(target: "wirespan::perf", "start: account open");

    let account_for_activate = account.clone();
    app.connect_activate(move |app| build_ui(app, account_for_activate.clone()));
    // A click on a new-article notification.
    wirespan::ui::refresh::install_notification_actions(&app);

    // Subscription links: every open (first launch or second instance)
    // carries one URI; normalize the feed:/feeds: schemes and land the
    // URL in the Add Feed dialog on whatever window exists (or the one
    // activation is about to build). Non-subscription opens are ignored,
    // matching upstream's "ignore netnewswire: URLs that are not theme
    // installs" posture (`4287e1e5d`).
    {
        app.connect_open(move |app, files, _hint| {
            let Some(url) = files.first().map(|f| f.uri()) else {
                return;
            };
            let Some(address) = wirespan::ui::add_feed_dialog::normalize_subscription_url(&url)
            else {
                info!(%url, "open: not a feed:/feeds: subscription link; ignored");
                return;
            };
            // GApplication delivers a launch-time URI through `open` and
            // never emits `activate`, so a link opened while wirespan wasn't
            // running found no window to show. Build it the usual way.
            if app.windows().is_empty() {
                app.activate();
            }
            let app = app.clone();
            glib::spawn_future_local(async move {
                // A fresh launch may still be inside connect_activate's
                // build_ui; yield until a window exists, then present.
                // (No Arc juggling needed: the app and the Account live
                // for the process duration in `main`.)
                for _ in 0..100 {
                    if !wirespan::nnw::launch::waiting()
                        && let Some(window) = app.windows().first().and_then(|w| {
                            w.clone()
                                .downcast::<wirespan::ui::window::WirespanWindow>()
                                .ok()
                        })
                    {
                        // The window first, or it can end up over its dialog.
                        window.present();
                        wirespan::ui::add_feed_dialog::present_with_url(&window, Some(&address));
                        return;
                    }
                    glib::timeout_future(std::time::Duration::from_millis(20)).await;
                }
                warn!("open: no main window appeared for the subscription link");
            });
        });
    }

    // v2.5.0: wire the system-tray indicator. Starts an SNI service when
    // the `run-in-background` GSetting is on so the user always has a
    // visible "wirespan is running" cue + a Quit menu item, regardless
    // of window-visibility state. Listens for GSetting changes too —
    // flipping the toggle on / off in Preferences immediately
    // shows / hides the icon. No-op when the schema isn't installed.
    wirespan::tray::wire(&app);
    // The unread count on the launcher icon (NetNewsWire's dock badge).
    wirespan::launcher::wire(&app);

    let exit = app.run_with_args(&args);

    // At-exit memory snapshot so every session has a record of its peak.
    // Always-on (not gated on debug mode); cheap and useful for triage.
    log_session_memory_summary();
    exit
}

/// The first start after Viaduct brings its feeds along. This has to come
/// before Wirespan's own folders exist.
#[cfg(not(windows))]
fn import_from_viaduct() {
    use wirespan::{preferences, viaduct_import};
    match viaduct_import::import_files() {
        Ok(true) => {
            preferences::import_from_viaduct();
            match wirespan::block_on_runtime(viaduct_import::import_logins()) {
                Ok(logins) => info!(logins, "copied Viaduct's sync logins"),
                Err(err) => warn!(?err, "couldn't copy Viaduct's sync logins"),
            }
        }
        Ok(false) => {}
        Err(err) => warn!(?err, "couldn't copy Viaduct's feeds"),
    }
}

fn log_session_memory_summary() {
    let (rss_mb, peak_mb) = wirespan::read_memory_mb();
    let budget_mb = 600u64;
    if peak_mb > budget_mb {
        tracing::warn!(
            rss_mb,
            peak_mb,
            budget_mb,
            "session exit: peak RSS exceeded the 600 MB envelope"
        );
    } else {
        tracing::info!(rss_mb, peak_mb, budget_mb, "session exit: memory summary");
    }
}

/// v2.6.14: install mimalloc tuning env vars before the global heap
/// initializes. `MIMALLOC_PURGE_DELAY` controls how long freed pages
/// sit in mimalloc's internal pools before being decommitted to the
/// OS. Default 1000 ms; we drop to 100 ms so a refresh cycle's
/// transient allocations come back to the OS quickly. Other defaults
/// stay in place. User-supplied env vars win.
fn tune_mimalloc() {
    if std::env::var_os("MIMALLOC_PURGE_DELAY").is_none() {
        // SAFETY: called before any thread is spawned and before any
        // tokio runtime is built. The `env::set_var` 2024-edition
        // unsafe marker exists for the multi-thread case.
        unsafe {
            std::env::set_var("MIMALLOC_PURGE_DELAY", "100");
        }
    }
}

/// Videos (an article's, or one in its own window) reach the screen through
/// system memory, not WebKit's DMA-BUF or GL video sinks. On NVIDIA's
/// driver those sinks showed a solid green picture over working sound
/// (seen with an RTX 3060 and WebKitGTK 2.54); with both off the same
/// video played. The cost, where the GPU path works, is one copy of each
/// frame through the CPU while a video plays. A variable the user set
/// stays as they set it. The web processes inherit these when they start.
#[cfg(not(windows))]
fn video_in_system_memory() {
    for name in [
        "WEBKIT_GST_DMABUF_SINK_DISABLED",
        "WEBKIT_GST_DISABLE_GL_SINK",
    ] {
        if std::env::var_os(name).is_none() {
            // SAFETY: as in `tune_mimalloc`: no other thread exists yet.
            unsafe {
                std::env::set_var(name, "1");
            }
        }
    }
}

fn init_tracing() {
    let mut default_level = "info,html5ever=error";
    if std::env::args().any(|arg| arg == "--debug") {
        // v2.6.17: pre-fix this said `debug,wirespan=trace,html5ever=error`
        // — global `debug` lit up h2 / hyper / rustls / tokio at debug
        // level, producing ~900 lines per second of GoAway frame
        // spam. A 10-min run logged 18 882 h2 debug lines vs 21 of
        // our `diag:` lines. Each tracing event allocates format
        // strings + field captures; that volume of churn is itself
        // a non-trivial contributor to per-cycle anon-heap growth.
        // Now: still raise wirespan's own modules to debug (so the
        // Debug menu's diagnostics surface fully) but keep
        // third-party crates at info, where h2/hyper stay quiet.
        // Override per-run via `RUST_LOG` if you genuinely need
        // upstream debug detail.
        default_level = "info,wirespan=debug,wirespan_core=debug,html5ever=error";
        wirespan::set_debug_mode(true);
    }
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    fmt().with_env_filter(filter).init();
}

/// Set `GSETTINGS_SCHEMA_DIR` to the source-tree `data/` (where `build.rs`
/// dropped `gschemas.compiled`) so `gio::Settings::new` finds our schema in
/// dev builds. Skipped if the user has already exported the variable, or if
/// we're running from an installed prefix where the system schema dir wins.
fn ensure_schema_dir() {
    if std::env::var_os("GSETTINGS_SCHEMA_DIR").is_some() {
        return;
    }
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    // After v1.5.0's workspace split, the binary crate sits at
    // `wirespan/` and the schema source still lives at the repo root's
    // `data/`. Walk one level up to reach it in dev builds.
    let schema_dir = std::path::Path::new(manifest_dir)
        .parent()
        .map(|p| p.join("data"))
        .unwrap_or_else(|| std::path::Path::new(manifest_dir).join("data"));
    if schema_dir.join("gschemas.compiled").exists() {
        // SAFETY: called before tokio runtime / gio init / threads spawn.
        unsafe {
            std::env::set_var("GSETTINGS_SCHEMA_DIR", &schema_dir);
        }
    }
}

fn build_ui(app: &gtk::Application, account: Arc<Account>) {
    // Phase 17 D-Bus re-summon: if a window already exists for this
    // application (run-in-background mode, hidden after close, then
    // re-activated via the dock icon or `gtk-launch`), present it
    // instead of building a second one. Without this branch, opening
    // wirespan while it's hidden silently spawns a second window and
    // the user ends up with two of them.
    if let Some(existing) = app
        .windows()
        .into_iter()
        .find_map(|w| w.downcast::<ui::window::WirespanWindow>().ok())
    {
        // A click on the icon starts the program and then activates it a
        // second time, with the window still loading. It is on its way.
        if wirespan::nnw::launch::waiting() {
            return;
        }
        let hidden = !existing.is_visible();
        existing.present();
        // Only a window that was hidden let go of its lists.
        if !hidden {
            return;
        }
        // v2.6.3 diagnostics: cancel the hidden-state RSS ticker and
        // log the re-show snapshot. Must run before the timeline
        // repopulate so the logged delta is "hidden idle → just
        // re-shown", not "hidden idle → re-shown + repopulated".
        existing.unhide_from_background();
        // Repopulate from the still-selected sidebar item so the user
        // lands back on the feed they were reading, plus any articles
        // that arrived while the window was hidden.
        existing.reload_current_timeline();
        return;
    }

    #[cfg(windows)]
    {
        icons::add_to_search_path();
        wirespan::win32::draw_text_smoothly();
    }
    // Light or dark comes first: everything below reads `theme::is_dark()`.
    wirespan::theme::init(wirespan::preferences::settings());
    // The look, over any system gtk.css, and in step with light and dark.
    wirespan::nnw::style::install();

    if let Some(settings) = wirespan::preferences::settings() {
        wirespan::preferences::apply_fonts(&settings);
    }
    wirespan::nnw::launch::begin();
    let window = ui::window::WirespanWindow::new(app, account.clone());
    wirespan::nnw::restore::apply_window_size(&window);
    wirespan::nnw::restore::apply_panes(&window);
    tracing::debug!(target: "wirespan::perf", "start: window built");
    wirespan::nnw::gpu::check(&window);
    wirespan::nnw::warmup::schedule(&window);
    wirespan::nnw::launch::arm(&window);

    // Compacting the databases and sweeping the caches can take seconds,
    // so they wait until the window is up and its first lists are loaded.
    wirespan::spawn_on_runtime(async move {
        tokio::time::sleep(STORAGE_MAINTENANCE_DELAY).await;
        account.maintain_storage().await;
    });
}
