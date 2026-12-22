// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! NetNewsWire's animations, from its source (`Mac/MainWindow/`,
//! `RSCore/AppKit/`). NetNewsWire animates little, and only where AppKit
//! moves something on screen:
//!
//! * the sidebar slides in and out (`NSSplitViewItem` collapse, about
//!   0.25 s) — [`slide_sidebar`];
//! * keyboard moves through the timeline and sidebar scroll there
//!   (`clipView.animator().bounds`, `NSAnimationContext`'s 0.25 s) —
//!   [`smooth_keyboard_scrolling`];
//! * disclosure triangles turn and a folder's feeds come into view
//!   (`animator().expandItem`, about 0.2 s) — [`note_expanded_rows`] and
//!   `nnw.css` ("Motion");
//! * sheets come down over the window — `nnw.css`;
//! * the article scrolls from the keyboard with momentum: WKWebView's
//!   for paging, a quicker, slower one of Viaduct's own for the arrows —
//!   [`smooth_article_scrolling`].
//!
//! Selection, the unread dot, the star, timeline reloads and article
//! swaps stay instant, as there. Every animation here (and GTK's own CSS
//! transitions) stops when the desktop turns animations off
//! (`gtk-enable-animations`, which GNOME's Reduce Motion sets).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

/// `NSAnimationContext`'s default duration.
const DURATION: Duration = Duration::from_millis(250);

/// Whether the desktop allows animations.
pub fn enabled() -> bool {
    gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations())
}

/// AppKit's default timing, ease-in-ease-out: cubic-bezier(0.42, 0, 0.58,
/// 1), here as the cubic it is close to.
fn ease_in_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Run `step` with the eased progress (0 to 1) on every frame of
/// `widget`'s frame clock for `duration`, then `done`. `step` returns
/// false to stop early (`done` doesn't run then).
fn animate(
    widget: &impl IsA<gtk::Widget>,
    duration: Duration,
    step: impl Fn(f64) -> bool + 'static,
    done: impl FnOnce() + 'static,
) {
    let start = Rc::new(Cell::new(None::<i64>));
    let done = RefCell::new(Some(done));
    widget.add_tick_callback(move |_, clock| {
        let now = clock.frame_time();
        let begun = start.get().unwrap_or_else(|| {
            start.set(Some(now));
            now
        });
        let t = (now - begun) as f64 / duration.as_micros() as f64;
        if !step(ease_in_out(t)) {
            return glib::ControlFlow::Break;
        }
        if t >= 1.0 {
            if let Some(done) = done.borrow_mut().take() {
                done();
            }
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

// ---- The sidebar ---------------------------------------------------------

thread_local! {
    /// The latest slide; an older one stops when a new toggle starts.
    static SLIDING: Cell<u32> = const { Cell::new(0) };
    /// The sidebar's width when it last slid out, to slide back to.
    static SIDEBAR_WIDTH: Cell<i32> = const { Cell::new(0) };
}

/// Slide the sidebar out (or in) by animating the split's divider, then
/// hide it (or leave it at its width). Returns false, and does nothing,
/// when animations are off or the split isn't laid out yet; the caller
/// then shows or hides it at once.
pub fn slide_sidebar(paned: &gtk::Paned, sidebar: &gtk::Widget, show: bool) -> bool {
    if !enabled() || !paned.is_mapped() {
        return false;
    }
    let generation = SLIDING.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    let current = |generation: u32| SLIDING.with(|s| s.get()) == generation;

    // The divider goes below the sidebar's minimum width on the way, so
    // the sidebar may shrink while it moves (GtkPaned clips it).
    paned.set_shrink_start_child(true);
    let width = if show {
        let width = sidebar_width(paned, sidebar);
        paned.set_position(0);
        sidebar.set_visible(true);
        width
    } else {
        let width = paned.position();
        SIDEBAR_WIDTH.with(|w| w.set(width));
        width
    };
    let (from, to) = if show { (0, width) } else { (width, 0) };

    let step = {
        let paned = paned.downgrade();
        move |p: f64| {
            if !current(generation) {
                return false;
            }
            if let Some(paned) = paned.upgrade() {
                let x = f64::from(from) + f64::from(to - from) * p;
                paned.set_position(x.round() as i32);
            }
            true
        }
    };
    let done = {
        let paned = paned.downgrade();
        let sidebar = sidebar.downgrade();
        move || {
            if !current(generation) {
                return;
            }
            let (Some(paned), Some(sidebar)) = (paned.upgrade(), sidebar.upgrade()) else {
                return;
            };
            if !show {
                sidebar.set_visible(false);
            }
            paned.set_position(width);
            paned.set_shrink_start_child(false);
        }
    };
    animate(paned, DURATION, step, done);
    true
}

/// The width the sidebar had before it slid out, or its natural width.
fn sidebar_width(paned: &gtk::Paned, sidebar: &gtk::Widget) -> i32 {
    let saved = SIDEBAR_WIDTH.with(Cell::get);
    if saved > 0 {
        saved
    } else {
        paned
            .position()
            .max(sidebar.measure(gtk::Orientation::Horizontal, -1).1)
    }
}

// ---- Scrolling -----------------------------------------------------------

/// WebKit's keyboard scrolling with momentum: its `KeyboardScrollingAnimator`,
/// the one WKWebView scrolls NetNewsWire's article with on the Mac. Space,
/// Shift+Space, Page Up and Page Down glide a page with it, Home and End
/// all the way. (Up and Down glide with [`ArrowGlide`], which stops sooner
/// and tops out slower than its spring.) WebKitGTK keeps it behind an
/// internal feature flag, off by default, and steps a fixed amount per key
/// repeat instead.
const KEYBOARD_MOMENTUM: &str = "EventHandlerDrivenSmoothKeyboardScrolling";

/// Turn WebKit's smooth scrolling and keyboard momentum on or off for
/// `view` with the desktop's animations, and follow them live: with
/// reduced motion every key jumps straight to where it scrolls. Up and
/// Down glide with [`ArrowGlide`] instead of WebKit's animator, whose
/// spring and top speed can't be tuned.
pub fn smooth_article_scrolling(view: &webkit6::WebView) {
    apply_article_scrolling(view, enabled());
    glide_arrow_keys(view);
    let Some(gtk_settings) = gtk::Settings::default() else {
        return;
    };
    let weak = view.downgrade();
    let handler = gtk_settings.connect_gtk_enable_animations_notify(move |settings| {
        if let Some(view) = weak.upgrade() {
            apply_article_scrolling(&view, settings.is_gtk_enable_animations());
        }
    });
    // GtkSettings outlives the view: drop the handler with it.
    let gtk_settings = gtk_settings.downgrade();
    let handler = RefCell::new(Some(handler));
    view.connect_destroy(move |_| {
        if let (Some(settings), Some(handler)) = (gtk_settings.upgrade(), handler.take()) {
            settings.disconnect(handler);
        }
    });
}

fn apply_article_scrolling(view: &webkit6::WebView, on: bool) {
    let Some(settings) = webkit6::prelude::WebViewExt::settings(view) else {
        return;
    };
    settings.set_enable_smooth_scrolling(on);
    if let Some(feature) = keyboard_momentum() {
        settings.set_feature_enabled(&feature, on);
    }
}

/// The arrow keys' glide in the article, in CSS pixels and seconds. A
/// held key speeds up toward [`ArrowGlide::TOP_SPEED`], reaching nine
/// tenths of it in about 0.45 s; let go, it slows to a stop in about
/// 0.2 s. A tap moves at least [`ArrowGlide::TAP`], about a line, as a
/// stepped arrow would. (WebKit's own animator, which this replaces for
/// Up and Down, tops out near twice the speed and takes about 0.4 s to
/// settle.)
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ArrowGlide {
    /// -1 up, 1 down, 0 released.
    held: f64,
    /// Seconds the key has been held.
    held_for: f64,
    /// Current speed, signed (CSS px/s).
    velocity: f64,
    /// How far this press has scrolled.
    travelled: f64,
    /// Still to cover after a short tap's release, signed.
    tap_left: f64,
}

impl ArrowGlide {
    /// The steady speed of a held key, CSS px per second.
    pub const TOP_SPEED: f64 = 900.0;
    /// How quickly a held key gets there: speed is `1 - e^(-t / RAMP)` of
    /// the top speed.
    pub const RAMP: f64 = 0.2;
    /// How quickly it stops once let go: speed falls by `e^(-t / STOP)`.
    pub const STOP: f64 = 0.06;
    /// The least one press scrolls, CSS px: WebKit's line step.
    pub const TAP: f64 = 40.0;
    /// Below this speed (CSS px/s) a released glide is over.
    const REST: f64 = 20.0;

    /// A key went down: `direction` is -1 for Up, 1 for Down.
    pub fn press(&mut self, direction: f64) {
        if self.held == direction {
            return; // a key repeat
        }
        if self.velocity.signum() != direction {
            self.velocity = 0.0;
        }
        *self = ArrowGlide {
            held: direction,
            velocity: self.velocity,
            ..Default::default()
        };
    }

    /// The key came up: glide to a stop, covering at least a line.
    pub fn release(&mut self) {
        if self.held == 0.0 {
            return;
        }
        let short = Self::TAP - self.travelled.abs();
        if short > 0.0 {
            self.tap_left = short * self.held;
        }
        self.held = 0.0;
    }

    /// Stop at once (the article lost the keys).
    pub fn halt(&mut self) {
        *self = ArrowGlide::default();
    }

    /// Whether anything is still moving or held.
    pub fn moving(&self) -> bool {
        self.held != 0.0 || self.velocity.abs() >= Self::REST || self.tap_left.abs() >= 0.5
    }

    /// Advance by `dt` seconds; the distance to scroll, signed CSS px.
    pub fn advance(&mut self, dt: f64) -> f64 {
        let dt = dt.clamp(0.0, 0.1);
        if self.held != 0.0 {
            self.held_for += dt;
            let target = self.held * Self::TOP_SPEED * (1.0 - (-self.held_for / Self::RAMP).exp());
            // Never slower than the speed a reversed or new press started at.
            self.velocity =
                if self.velocity.abs() > target.abs() && self.velocity.signum() == self.held {
                    self.velocity
                } else {
                    target
                };
            let step = self.velocity * dt;
            self.travelled += step;
            return step;
        }
        let decay = (-dt / Self::STOP).exp();
        let mut step = self.velocity * Self::STOP * (1.0 - decay);
        self.velocity *= decay;
        if self.velocity.abs() < Self::REST {
            self.velocity = 0.0;
        }
        if self.tap_left != 0.0 {
            // A tap eases out over its remaining line the same way.
            let tap_step = self.tap_left * (1.0 - decay);
            self.tap_left -= tap_step;
            if self.tap_left.abs() < 0.5 {
                step += self.tap_left;
                self.tap_left = 0.0;
            }
            step += tap_step;
        }
        step
    }
}

/// Up and Down in the article: when the article has the keys, consume
/// them and scroll with [`ArrowGlide`] on the view's frame clock. The
/// scroll runs in an isolated script world of Viaduct's own; the
/// article's own JavaScript stays off. With reduced motion the keys go to
/// WebKit as before.
fn glide_arrow_keys(view: &webkit6::WebView) {
    use gtk::gdk::Key;
    let glide = Rc::new(RefCell::new(ArrowGlide::default()));
    let ticking = Rc::new(Cell::new(None::<gtk::TickCallbackId>));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = view.downgrade();
    keys.connect_key_pressed(glib::clone!(
        #[strong]
        glide,
        #[strong]
        ticking,
        move |_, key, _, modifiers| {
            let direction = match key {
                Key::Up | Key::KP_Up => -1.0,
                Key::Down | Key::KP_Down => 1.0,
                _ => return glib::Propagation::Proceed,
            };
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !modifiers.is_empty() && modifiers != gtk::gdk::ModifierType::LOCK_MASK
                || !enabled()
                || !article_owns_arrows(&view)
            {
                return glib::Propagation::Proceed;
            }
            glide.borrow_mut().press(direction);
            start_glide(&view, &glide, &ticking);
            glib::Propagation::Stop
        }
    ));
    keys.connect_key_released(glib::clone!(
        #[strong]
        glide,
        move |_, key, _, _| {
            if matches!(key, Key::Up | Key::KP_Up | Key::Down | Key::KP_Down) {
                glide.borrow_mut().release();
            }
        }
    ));
    view.add_controller(keys);

    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave(glib::clone!(
        #[strong]
        glide,
        move |_| glide.borrow_mut().halt()
    ));
    view.add_controller(focus);
}

/// Whether Up and Down are the article's own now, not the timeline's
/// (`nnw::arrows`).
fn article_owns_arrows(view: &webkit6::WebView) -> bool {
    view.root()
        .and_downcast::<crate::ui::window::ViaductWindow>()
        .is_some_and(|window| window.arrows_stay_in_pane() && window.article_has_focus())
}

/// Tick `glide` on `view`'s frame clock until it comes to rest.
fn start_glide(
    view: &webkit6::WebView,
    glide: &Rc<RefCell<ArrowGlide>>,
    ticking: &Rc<Cell<Option<gtk::TickCallbackId>>>,
) {
    if let Some(id) = ticking.take() {
        ticking.set(Some(id));
        return; // already running
    }
    let last = Cell::new(None::<i64>);
    let carry = Cell::new(0.0_f64);
    let glide = glide.clone();
    let ticking_inner = ticking.clone();
    let id = view.add_tick_callback(move |view, clock| {
        let now = clock.frame_time();
        let dt = last
            .replace(Some(now))
            .map_or(1.0 / 60.0, |then| (now - then) as f64 / 1e6);
        let mut glide = glide.borrow_mut();
        // Whole pixels only, carrying the rest, so the page lands on them.
        let step = glide.advance(dt) + carry.get();
        let whole = step.trunc();
        carry.set(step - whole);
        if whole != 0.0 {
            scroll_article_by(view, whole);
        }
        if glide.moving() {
            glib::ControlFlow::Continue
        } else {
            ticking_inner.set(None);
            glib::ControlFlow::Break
        }
    });
    ticking.set(Some(id));
}

/// Viaduct's own script world in the article view.
const SCROLL_WORLD: &str = "viaduct-scroll";

/// Scroll the article by `dy` CSS px at once (any CSS `scroll-behavior`
/// aside, which would ease each frame's step).
fn scroll_article_by(view: &webkit6::WebView, dy: f64) {
    use webkit6::prelude::WebViewExt;
    let script = format!("window.scrollBy({{top: {dy}, behavior: 'instant'}})");
    view.evaluate_javascript(
        &script,
        Some(SCROLL_WORLD),
        None,
        None::<&gio::Cancellable>,
        |result| {
            if let Err(e) = result {
                tracing::debug!(%e, "article glide step failed");
            }
        },
    );
}

/// WebKit's keyboard momentum feature, where this WebKitGTK has it.
fn keyboard_momentum() -> Option<webkit6::Feature> {
    let features = webkit6::Settings::all_features()?;
    (0..features.length())
        .filter_map(|i| features.get(i))
        .find(|feature| feature.identifier().as_deref() == Some(KEYBOARD_MOMENTUM))
}

/// Keys that move the selection (Viaduct's shortcuts and the list's own).
fn moves_selection(key: gtk::gdk::Key) -> bool {
    use gtk::gdk::Key;
    matches!(
        key,
        Key::Up
            | Key::Down
            | Key::KP_Up
            | Key::KP_Down
            | Key::Home
            | Key::End
            | Key::j
            | Key::k
            | Key::n
            | Key::N
    )
}

/// Scroll `scroller` smoothly when the keyboard moves the selection out of
/// view, as NetNewsWire scrolls its timeline and sidebar with
/// `animator()`. The list still decides where to scroll; this eases the
/// view from where it was to there over 0.25 s. Scrolling by wheel,
/// touchpad or scroll bar is untouched.
pub fn smooth_keyboard_scrolling(window: &impl IsA<gtk::Window>, scroller: &gtk::ScrolledWindow) {
    let adjustment = scroller.vadjustment();
    let state = Rc::new(ScrollState::default());
    state.last.set(adjustment.value());
    SCROLLERS.with_borrow_mut(|scrollers| {
        scrollers.retain(|(s, _)| s.upgrade().is_some());
        scrollers.push((scroller.downgrade(), state.clone()));
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let state = state.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let plain = !modifiers.intersects(
                gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK,
            );
            if plain && moves_selection(key) {
                state.key_at.set(Some(Instant::now()));
            }
            glib::Propagation::Proceed
        });
    }
    window.as_ref().add_controller(keys);

    let weak_scroller = scroller.downgrade();
    adjustment.connect_value_changed(move |adjustment| {
        let value = adjustment.value();
        // Our own change. GtkAdjustment's value-changed doesn't recurse:
        // a change made inside the handler comes back after it returns.
        let ours = state
            .expect
            .take()
            .is_some_and(|expected| (expected - value).abs() < 0.5);
        if state.setting.get() || ours {
            return;
        }
        let from = state.last.replace(value);
        let fresh = state
            .key_at
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(200));
        if let Some(target) = state.target.get() {
            // The list holding its scroll target while we ease toward it:
            // keep easing.
            if (value - target).abs() < 0.5 {
                state.set(adjustment, state.shown.get());
                return;
            }
            // The list rounding our value to a whole row offset.
            if (value - state.shown.get()).abs() < 2.0 {
                return;
            }
            // Anything else (a wheel, a new key): give way to it.
            state.target.set(None);
            if !fresh {
                return;
            }
        }
        if !fresh || !enabled() || (value - from).abs() < 1.0 {
            return;
        }
        let Some(scroller) = weak_scroller.upgrade() else {
            return;
        };
        let start = if state.target.get().is_some() {
            state.shown.get()
        } else {
            from
        };
        state.key_at.set(None);
        state.target.set(Some(value));
        let generation = state.generation.get() + 1;
        state.generation.set(generation);
        state.set(adjustment, start);

        let step = {
            let state = state.clone();
            let adjustment = adjustment.clone();
            move |p: f64| {
                if state.generation.get() != generation || state.target.get().is_none() {
                    return false;
                }
                state.set(&adjustment, start + (value - start) * p);
                true
            }
        };
        let done = {
            let state = state.clone();
            let adjustment = adjustment.clone();
            move || {
                if state.generation.get() == generation {
                    state.set(&adjustment, value);
                    state.target.set(None);
                }
            }
        };
        animate(&scroller, DURATION, step, done);
    });
}

thread_local! {
    /// The scrollers [`smooth_keyboard_scrolling`] eases, with their state.
    static SCROLLERS: RefCell<Vec<(glib::WeakRef<gtk::ScrolledWindow>, Rc<ScrollState>)>> =
        RefCell::default();
}

fn scroll_state(scroller: &gtk::ScrolledWindow) -> Option<Rc<ScrollState>> {
    SCROLLERS.with_borrow(|scrollers| {
        scrollers
            .iter()
            .find(|(s, _)| s.upgrade().as_ref() == Some(scroller))
            .map(|(_, state)| state.clone())
    })
}

/// Where `scroller` is headed: the end of the keyboard scroll it is
/// easing through, or where it is.
pub fn scroll_target(scroller: &gtk::ScrolledWindow) -> f64 {
    scroll_state(scroller)
        .and_then(|state| state.target.get())
        .unwrap_or_else(|| scroller.vadjustment().value())
}

/// Scroll `scroller` to `value` as a selection key scrolls it: eased from
/// where it shows now (from where an easing in progress has got to), or
/// at once with reduced motion.
pub fn ease_to(scroller: &gtk::ScrolledWindow, value: f64) {
    if let Some(state) = scroll_state(scroller) {
        state.key_at.set(Some(Instant::now()));
    }
    scroller.vadjustment().set_value(value);
}

#[derive(Default)]
struct ScrollState {
    /// The value before the latest change.
    last: Cell<f64>,
    /// When a selection key was last pressed.
    key_at: Cell<Option<Instant>>,
    /// Where the list wants to be while we ease toward it.
    target: Cell<Option<f64>>,
    /// The value we last showed.
    shown: Cell<f64>,
    /// Set while we change the value ourselves.
    setting: Cell<bool>,
    /// The value we set, until its (possibly late) change signal arrives.
    expect: Cell<Option<f64>>,
    generation: Cell<u32>,
}

impl ScrollState {
    fn set(&self, adjustment: &gtk::Adjustment, value: f64) {
        self.setting.set(true);
        self.expect.set(Some(value));
        adjustment.set_value(value);
        self.setting.set(false);
        self.shown.set(value);
        self.last.set(adjustment.value());
    }
}

// ---- Disclosure ----------------------------------------------------------

thread_local! {
    /// Rows a folder's expansion just added, to fade in when they bind.
    static APPEARING: RefCell<Vec<(glib::WeakRef<gtk::TreeListRow>, Instant)>> =
        RefCell::default();
}

/// Note the rows an expansion adds to the sidebar's tree model (`inner`,
/// before the list hears of them), so [`appear`] can fade them in. A
/// rebuild of the whole tree adds rows too, but not right under their
/// own parent's row, so it doesn't count.
pub fn note_expanded_rows(inner: &gio::ListModel, position: u32, removed: u32, added: u32) {
    if removed != 0 || added == 0 || position == 0 || !enabled() {
        return;
    }
    let row = |i: u32| inner.item(i).and_downcast::<gtk::TreeListRow>();
    let (Some(parent), Some(first)) = (row(position - 1), row(position)) else {
        return;
    };
    if first.parent().as_ref() != Some(&parent) || !parent.is_expanded() {
        return;
    }
    let now = Instant::now();
    APPEARING.with_borrow_mut(|rows| {
        rows.retain(|(row, at)| row.upgrade().is_some() && at.elapsed() < DURATION);
        rows.extend(
            (position..position + added)
                .filter_map(row)
                .map(|r| (r.downgrade(), now)),
        );
    });
}

/// Fade `widget` in if it is being bound to a row an expansion just
/// added (`nnw.css`, `.nnw-appear`).
pub fn appear(row: &gtk::TreeListRow, widget: &gtk::Widget) {
    let fresh = APPEARING.with_borrow(|rows| {
        rows.iter()
            .any(|(r, at)| at.elapsed() < DURATION && r.upgrade().is_some_and(|r| &r == row))
    });
    if !fresh {
        widget.remove_css_class("nnw-appear");
        return;
    }
    widget.add_css_class("nnw-appear");
    let widget = widget.downgrade();
    glib::timeout_add_local_once(DURATION, move || {
        if let Some(widget) = widget.upgrade() {
            widget.remove_css_class("nnw-appear");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `glide` for `seconds` in 60 Hz frames; the distance covered.
    fn run(glide: &mut ArrowGlide, seconds: f64) -> f64 {
        let frames = (seconds * 60.0).round() as usize;
        (0..frames).map(|_| glide.advance(1.0 / 60.0)).sum()
    }

    /// A held key speeds up to the top speed, nine tenths of it within
    /// half a second, and never passes it.
    #[test]
    fn held_arrow_reaches_its_top_speed() {
        let mut glide = ArrowGlide::default();
        glide.press(1.0);
        run(&mut glide, 0.45);
        assert!(
            glide.velocity > 0.85 * ArrowGlide::TOP_SPEED,
            "{}",
            glide.velocity
        );
        run(&mut glide, 2.0);
        assert!(glide.velocity <= ArrowGlide::TOP_SPEED);
        // A second of steady holding covers about the top speed's distance.
        let second = run(&mut glide, 1.0);
        assert!((second - ArrowGlide::TOP_SPEED).abs() < 10.0, "{second}");
    }

    /// Let go at full speed, it stops within a quarter second, gliding on
    /// only a short way.
    #[test]
    fn released_arrow_stops_quickly() {
        let mut glide = ArrowGlide::default();
        glide.press(1.0);
        run(&mut glide, 2.0);
        glide.release();
        let after = run(&mut glide, 0.25);
        assert!(!glide.moving(), "still at {}", glide.velocity);
        assert!(after < 0.1 * ArrowGlide::TOP_SPEED, "glided {after}");
        assert_eq!(run(&mut glide, 0.5), 0.0);
    }

    /// A tap scrolls about one line, as a stepped arrow would, both ways.
    #[test]
    fn tapped_arrow_moves_a_line() {
        for direction in [1.0, -1.0] {
            let mut glide = ArrowGlide::default();
            glide.press(direction);
            let mut moved = run(&mut glide, 0.05);
            glide.release();
            moved += run(&mut glide, 0.5);
            assert!(!glide.moving());
            assert!(
                moved * direction >= ArrowGlide::TAP - 0.5
                    && moved * direction < 1.5 * ArrowGlide::TAP,
                "{moved}"
            );
        }
    }

    /// Key repeats change nothing; the other arrow turns the glide round
    /// from rest; losing the keys stops it at once.
    #[test]
    fn arrow_glide_repeats_reverses_and_halts() {
        let mut glide = ArrowGlide::default();
        glide.press(1.0);
        run(&mut glide, 0.3);
        let before = glide.clone();
        glide.press(1.0);
        assert_eq!(glide, before);
        glide.press(-1.0);
        assert_eq!(glide.velocity, 0.0);
        assert!(run(&mut glide, 0.3) < 0.0);
        glide.halt();
        assert!(!glide.moving());
        assert_eq!(run(&mut glide, 0.2), 0.0);
    }

    /// A web view with a session of its own, like the article's. WebKit's
    /// shared session aborts the test program as it exits when another
    /// test has loaded a page in a session of its own.
    fn web_view() -> webkit6::WebView {
        webkit6::WebView::builder()
            .network_session(&webkit6::NetworkSession::new_ephemeral())
            .build()
    }

    /// Whether `view` scrolls smoothly and with keyboard momentum.
    fn article_scrolling(view: &webkit6::WebView) -> (bool, bool) {
        let settings = webkit6::prelude::WebViewExt::settings(view).unwrap();
        let feature = keyboard_momentum().expect("WebKit has keyboard momentum");
        (
            settings.enables_smooth_scrolling(),
            settings.is_feature_enabled(&feature),
        )
    }

    /// The article scrolls with WebKit's keyboard momentum while the
    /// desktop allows animations, and steps without it (and without
    /// smooth scrolling) with reduced motion, following the desktop live.
    #[gtk::test]
    fn article_scrolling_follows_reduced_motion() {
        let Some(gtk_settings) = gtk::Settings::default() else {
            return; // no display
        };
        assert!(keyboard_momentum().is_some(), "{KEYBOARD_MOMENTUM} missing");
        let animations = gtk_settings.is_gtk_enable_animations();
        gtk_settings.set_gtk_enable_animations(true);

        let view = web_view();
        smooth_article_scrolling(&view);
        assert_eq!(article_scrolling(&view), (true, true));

        gtk_settings.set_gtk_enable_animations(false);
        assert_eq!(article_scrolling(&view), (false, false));

        gtk_settings.set_gtk_enable_animations(true);
        assert_eq!(article_scrolling(&view), (true, true));

        gtk_settings.set_gtk_enable_animations(animations);
    }

    /// Keyboard momentum is a per-view setting: another WebView, such as
    /// the video window's, keeps WebKit's default.
    #[gtk::test]
    fn keyboard_momentum_is_the_articles_alone() {
        if gtk::Settings::default().is_none() {
            return;
        }
        let other = web_view();
        let settings = webkit6::prelude::WebViewExt::settings(&other).unwrap();
        let feature = keyboard_momentum().expect("WebKit has keyboard momentum");
        assert!(!settings.is_feature_enabled(&feature));
    }

    #[test]
    fn easing_starts_and_ends_at_rest_and_never_turns_back() {
        assert_eq!(ease_in_out(0.0), 0.0);
        assert_eq!(ease_in_out(1.0), 1.0);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-9);
        // Clamped outside 0..1 (a late frame overshoots t).
        assert_eq!(ease_in_out(1.4), 1.0);
        let mut last = 0.0;
        for i in 1..=100 {
            let v = ease_in_out(f64::from(i) / 100.0);
            assert!(v >= last);
            last = v;
        }
        // Slow at both ends, as ease-in-ease-out is.
        assert!(ease_in_out(0.1) < 0.1);
        assert!(ease_in_out(0.9) > 0.9);
    }

    #[test]
    fn selection_keys_are_the_navigation_keys() {
        use gtk::gdk::Key;
        for key in [Key::Down, Key::Up, Key::j, Key::k, Key::n] {
            assert!(moves_selection(key));
        }
        for key in [Key::space, Key::Return, Key::a] {
            assert!(!moves_selection(key));
        }
    }
}
