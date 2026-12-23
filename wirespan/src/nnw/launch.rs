// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The window opens complete.
//!
//! The sidebar, the unread counts, the timeline, its icons, the last
//! article and the glass each load on their own. With the window already
//! up, every one of them was a jump: recorded at 60 frames a second, the
//! first second and a half showed an empty timeline, placeholder icons and
//! "No article selected", and then five changes one after the other.
//!
//! So the window is shown once they are in. What the first picture needs
//! takes a [`Hold`] while it loads:
//!
//! * [`hold`] for the lists and the counts, which come from the database.
//! * [`hold_picture`] for icons, thumbnails, the glass and the article.
//!   Some may have to come from the network, and the article's web process
//!   is still starting, so the window waits [`PICTURES`] for them and no
//!   longer. Drawing the first frame gives them about as long again, and
//!   the article then fades in (`ui/article_renderer_widget.rs`).
//!
//! After [`DEADLINE`] the window opens with what there is, so a slow disk
//! or a huge library never leaves a click without an answer. Once it is up,
//! both functions return `None` and cost nothing.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;

/// The longest the window waits for everything, from [`arm`] on.
const DEADLINE: Duration = Duration::from_millis(1000);

/// How much longer it waits for icons, thumbnails, the glass and the
/// article alone.
const PICTURES: Duration = Duration::from_millis(100);

/// Rows the timeline starts with, more than the tallest screen shows. The
/// list makes some 200 rows at once when it can, and making and measuring
/// them took longer than everything else the first frame needs.
const FIRST_ROWS: usize = 40;

/// With this many rows the list makes no more until it is scrolled.
const LIST_ROWS: usize = 240;

#[derive(Default)]
struct Launch {
    window: Option<glib::WeakRef<gtk::Window>>,
    armed: Option<Instant>,
    /// Loads still running that the first picture can't do without.
    needs: u32,
    pictures: u32,
    /// Set while only pictures are missing.
    waiting_for_pictures: bool,
    /// What waits for the window to be up, such as the welcome sheet.
    after: Vec<Box<dyn FnOnce()>>,
}

thread_local! {
    static LAUNCH: RefCell<Option<Launch>> = const { RefCell::new(None) };
}

/// Something the first picture waits for, until this is dropped.
#[must_use = "the window stops waiting when this is dropped"]
pub struct Hold {
    /// For the log: `RUST_LOG=wirespan::perf=debug` shows what took long.
    what: &'static str,
    picture: bool,
}

impl Drop for Hold {
    fn drop(&mut self) {
        LAUNCH.with_borrow_mut(|launch| {
            let Some(launch) = launch else { return };
            let count = if self.picture {
                &mut launch.pictures
            } else {
                &mut launch.needs
            };
            *count = count.saturating_sub(1);
            tracing::trace!(
                target: "wirespan::perf",
                what = self.what,
                ms = launch.armed.map(|at| at.elapsed().as_millis() as u64),
                "launch: in"
            );
        });
        check_soon();
    }
}

fn take(what: &'static str, picture: bool) -> Option<Hold> {
    LAUNCH.with_borrow_mut(|launch| {
        let launch = launch.as_mut()?;
        if picture {
            launch.pictures += 1;
        } else {
            launch.needs += 1;
        }
        Some(Hold { what, picture })
    })
}

/// Keep the window back until the returned hold is dropped.
pub fn hold(what: &'static str) -> Option<Hold> {
    take(what, false)
}

/// The same for a picture or the article: it waits less for them.
pub fn hold_picture(what: &'static str) -> Option<Hold> {
    take(what, true)
}

/// Whether the window is still waiting to be shown.
pub fn waiting() -> bool {
    LAUNCH.with_borrow(Option::is_some)
}

/// Run `f` once the window is up: now, unless it is still waiting.
pub fn after(f: impl FnOnce() + 'static) {
    let now = LAUNCH.with_borrow_mut(|launch| match launch {
        Some(launch) => {
            launch.after.push(Box::new(f));
            None
        }
        None => Some(f),
    });
    if let Some(f) = now {
        f();
    }
}

/// Start waiting. Call before the window is built, which starts the loads.
pub fn begin() {
    LAUNCH.set(Some(Launch::default()));
}

/// The window is built: show it once everything is in, or at the deadline.
pub fn arm(window: &impl IsA<gtk::Window>) {
    let window = window.as_ref();
    LAUNCH.with_borrow_mut(|launch| {
        if let Some(launch) = launch {
            launch.window = Some(window.downgrade());
            launch.armed = Some(Instant::now());
        }
    });
    // Opens the way to the graphics card while the loads run.
    WidgetExt::realize(window);
    // Whoever else shows it (a feed link, a notification) ends the wait.
    window.connect_map(|_| finish());
    glib::timeout_add_local_once(DEADLINE, || {
        if waiting() {
            tracing::debug!(target: "wirespan::perf", "launch: showing the window at the deadline");
            show();
        }
    });
    check_soon();
}

/// How many of `count` articles to list before the window shows: all of
/// them once it is up, else the first few, down to the one that `selected`
/// says will be selected.
pub fn first_rows(count: usize, selected: impl FnOnce() -> Option<usize>) -> usize {
    if !waiting() {
        return count;
    }
    let selected = selected().map_or(0, |index| index + 1);
    (selected + FIRST_ROWS / 2).max(FIRST_ROWS).min(count)
}

/// How many of the `left` articles to add to the `shown` ones next: a few,
/// so that no frame takes long, until the list has the rows it wants.
pub fn next_rows(shown: usize, left: usize) -> usize {
    if shown >= LIST_ROWS {
        left
    } else {
        left.min(FIRST_ROWS / 2)
    }
}

/// Lay the window out while the last loads finish. A list measures the text
/// of some 200 rows the first time, a quarter of a second in which the
/// window would otherwise be up to be drawn. Shown at another size, it
/// keeps most of that work.
pub fn lay_out() {
    let window = LAUNCH.with_borrow(|launch| launch.as_ref()?.window.as_ref()?.upgrade());
    let Some((window, content)) = window.and_then(|w| Some((w.clone(), w.child()?))) else {
        return;
    };
    let (width, height) = window.default_size();
    let (least_width, ..) = content.measure(gtk::Orientation::Horizontal, -1);
    let width = width.max(least_width);
    let (least_height, ..) = content.measure(gtk::Orientation::Vertical, width);
    content.allocate(width, height.max(least_height), -1, None);
}

/// Look again once the main loop has nothing else to do, because the end of
/// one load often starts the next.
fn check_soon() {
    let armed = LAUNCH.with_borrow(|launch| launch.as_ref().is_some_and(|l| l.armed.is_some()));
    if armed {
        glib::idle_add_local_full(glib::Priority::LOW, || {
            check();
            glib::ControlFlow::Break
        });
    }
}

fn check() {
    enum Next {
        Wait,
        Pictures,
        Show,
    }
    let next = LAUNCH.with_borrow_mut(|launch| {
        let Some(launch) = launch.as_mut().filter(|l| l.armed.is_some()) else {
            return Next::Wait;
        };
        match (launch.needs, launch.pictures) {
            (0, 0) => Next::Show,
            (0, _) if !launch.waiting_for_pictures => {
                launch.waiting_for_pictures = true;
                Next::Pictures
            }
            _ => Next::Wait,
        }
    });
    match next {
        Next::Wait => {}
        Next::Show => show(),
        Next::Pictures => {
            glib::timeout_add_local_once(PICTURES, show);
        }
    }
}

fn show() {
    let window = LAUNCH.with_borrow(|launch| launch.as_ref()?.window.as_ref()?.upgrade());
    if let Some(window) = window {
        window.present();
    }
}

fn finish() {
    let Some(launch) = LAUNCH.take() else { return };
    if let Some(armed) = launch.armed {
        tracing::debug!(
            target: "wirespan::perf",
            waited_ms = armed.elapsed().as_millis() as u64,
            missing = launch.needs,
            missing_pictures = launch.pictures,
            "launch: window shown"
        );
    }
    // Not from inside `map`: a sheet needs its parent all the way up.
    for f in launch.after {
        glib::idle_add_local_once(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// `LAUNCH` with nothing to wait for but `needs` and `pictures`.
    fn counts() -> Option<(u32, u32)> {
        LAUNCH.with_borrow(|launch| launch.as_ref().map(|l| (l.needs, l.pictures)))
    }

    #[test]
    fn holds_count_only_while_the_window_waits() {
        assert!(hold("list").is_none());
        begin();
        let list = hold("list");
        let icon = hold_picture("icon");
        assert_eq!(counts(), Some((1, 1)));
        drop(list);
        assert_eq!(counts(), Some((0, 1)));
        finish();
        assert!(!waiting());
        // One that outlives the wait has nothing left to end.
        drop(icon);
        assert!(hold_picture("icon").is_none());
    }

    #[test]
    fn the_list_starts_with_the_rows_it_needs() {
        assert_eq!(first_rows(1000, || None), 1000);
        begin();
        assert_eq!(first_rows(1000, || None), 40);
        assert_eq!(first_rows(12, || None), 12);
        assert_eq!(first_rows(1000, || Some(5)), 40);
        assert_eq!(first_rows(1000, || Some(99)), 120);
        assert_eq!(first_rows(100, || Some(99)), 100);
        LAUNCH.set(None);
        assert_eq!(next_rows(40, 960), 20);
        assert_eq!(next_rows(40, 7), 7);
        assert_eq!(next_rows(240, 760), 760);
    }

    #[test]
    fn what_comes_after_runs_at_once_without_a_wait() {
        let ran = Rc::new(Cell::new(false));
        let ran_there = ran.clone();
        after(move || ran_there.set(true));
        assert!(ran.get());
        begin();
        let early = Rc::new(Cell::new(false));
        let early_there = early.clone();
        after(move || early_there.set(true));
        assert!(!early.get());
        LAUNCH.set(None);
    }
}
