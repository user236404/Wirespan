// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for
// details.

//! The scroll edge effect of macOS 26. The timeline and the article
//! scroll up under their toolbar strips, and a strip shows what passes
//! beneath it: dimmed, softened near its bottom edge and blurred past
//! reading toward the top.
//!
//! Measured on the reference screenshot (taken at 2x; in points here):
//! - About a fifth of the content comes through. Under the article strip
//!   a white picture (217) comes out at 72 and the empty page (30) at 38:
//!   the strip is the band's color (#2A2928) at 80% over the content. The
//!   timeline strip's text agrees.
//! - Near the strip's bottom edge a row's text is only softened and still
//!   legible; 30pt higher its favicon is a smudge.
//! - The strip ends in a hard edge: below it the content is sharp and at
//!   full strength.
//!
//! How: each strip floats over its pane's content in a `GtkOverlay`, and
//! the content starts [`INSET`] down (a spacer header in the timeline,
//! padding on the article page), so at rest nothing sits under a strip.
//! [`ScrollEdge`] draws the content sharp below the strip and, under it,
//! the same render nodes again (GTK reuses them) blurred, with the tint
//! over them, thickening toward the top. The renderer does the blur over
//! a strip's area and no more, in the same frame as the content.
//!
//! What it costs: while the content scrolls, the strips are drawn again
//! every frame (still, nothing changes). Without a GPU (software GL)
//! scrolling an article then takes about 35 % of a core instead of 25 %
//! (65 % with the glass and the glow on as well); on a GPU it is a few
//! small shader passes. It has a switch of its own in Settings
//! (`see-through-toolbars`), so it stays when the wallpaper's light is
//! off: with this off the strips go solid and nothing is drawn under them.
//!
//! A row the keyboard (or a click on its visible part) selects while it
//! is under the strip is scrolled out from under it, as NetNewsWire's
//! content insets keep it.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk};

/// How far down the content starts: a toolbar strip (52pt) and the
/// hairline under it.
pub const INSET: i32 = 53;
/// The blur (GSK's radius; sigma is half): a row's text near the strip's
/// bottom edge stays legible, as in the screenshot.
const BLUR: f32 = 3.0;
/// The tint's opacity at the strip's top. It thins to the palette's 80%
/// by [`TINT_REACH`] of the way down, so the content fades toward the
/// top, where macOS blurs it more. (A second, heavier blur did that
/// too, at about a third more of the cost of a scrolling frame drawn
/// without a GPU; the screenshot can't tell them apart under the tint.)
const TINT_TOP: f32 = 0.9;
const TINT_REACH: f32 = 0.6;

// ---- The container -------------------------------------------------------

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ScrollEdge {
        /// The pane's content, filling the container.
        pub content: RefCell<Option<gtk::Widget>>,
        /// The toolbar strip floating over its top.
        pub strip: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ScrollEdge {
        const NAME: &'static str = "NnwScrollEdge";
        type Type = super::ScrollEdge;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("nnw-scroll-edge");
        }
    }

    impl ObjectImpl for ScrollEdge {
        fn dispose(&self) {
            for child in [self.strip.take(), self.content.take()]
                .into_iter()
                .flatten()
            {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ScrollEdge {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            // The content's size, but never narrower than the strip's
            // title and buttons.
            let (mut min, mut nat) = (0, 0);
            for child in [self.content.borrow().clone(), self.strip.borrow().clone()]
                .into_iter()
                .flatten()
            {
                let (child_min, child_nat, _, _) = child.measure(orientation, for_size);
                min = min.max(child_min);
                nat = nat.max(child_nat);
            }
            (min, nat, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            if let Some(content) = self.content.borrow().as_ref() {
                content.allocate(width, height, -1, None);
            }
            if let Some(strip) = self.strip.borrow().as_ref() {
                let (_, natural, _, _) = strip.measure(gtk::Orientation::Vertical, width);
                strip.allocate(width, natural.min(height), -1, None);
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let content = self.content.borrow().clone();
            let strip = self.strip.borrow().clone();
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            let below = strip.as_ref().map_or(0.0, |s| s.height() as f32);
            if let Some(content) = &content {
                // Sharp below the strip...
                snapshot.push_clip(&graphene::Rect::new(0.0, below, width, height - below));
                obj.snapshot_child(content, snapshot);
                snapshot.pop();
                // ...and under it, the same picture (GTK reuses the
                // content's render nodes) blurred and dimmed, over the
                // pane's own color.
                if below > 0.0 {
                    draw_under_strip(
                        snapshot,
                        &graphene::Rect::new(0.0, 0.0, width, below),
                        |s| obj.snapshot_child(content, s),
                    );
                }
            }
            if let Some(strip) = &strip {
                obj.snapshot_child(strip, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct ScrollEdge(ObjectSubclass<imp::ScrollEdge>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ScrollEdge {
    fn new(content: &gtk::Widget, strip: &gtk::Widget) -> Self {
        let edge: Self = glib::Object::new();
        edge.set_vexpand(true);
        edge.set_hexpand(true);
        // The strip goes last: it draws, and is picked, on top.
        content.set_parent(&edge);
        strip.set_parent(&edge);
        edge.imp().content.replace(Some(content.clone()));
        edge.imp().strip.replace(Some(strip.clone()));
        if let Some(settings) = crate::preferences::settings() {
            let weak = edge.downgrade();
            settings.connect_changed(Some(super::keys::SEE_THROUGH_TOOLBARS), move |_, _| {
                if let Some(edge) = weak.upgrade() {
                    edge.queue_draw();
                }
            });
        }
        edge
    }
}

/// Whether what scrolls under a strip shows through it.
fn see_through() -> bool {
    crate::preferences::settings()
        .map(|s| s.boolean(super::keys::SEE_THROUGH_TOOLBARS))
        .unwrap_or(true)
}

/// Draw what passes under a strip covering `strip`: the content (drawn by
/// `content`) blurred, then the tint. Not see-through, the strip is solid,
/// the band's color (in light mode the pane's own, beneath), and nothing
/// under it is drawn.
fn draw_under_strip(
    snapshot: &gtk::Snapshot,
    strip: &graphene::Rect,
    content: impl Fn(&gtk::Snapshot),
) {
    let dark = crate::theme::is_dark();
    if !see_through() {
        if let Some(band) = super::palette::color("band-bg", dark) {
            snapshot.append_color(&band, strip);
        }
        return;
    }
    snapshot.push_clip(strip);
    snapshot.push_blur(f64::from(BLUR));
    // Only what the blur can reach: the strip and a margin.
    snapshot.push_clip(&strip.inset_r(-2.0 * BLUR, -2.0 * BLUR));
    content(snapshot);
    snapshot.pop();
    snapshot.pop();
    let tint = super::palette::color("scroll-edge-tint", dark).unwrap_or(gdk::RGBA::TRANSPARENT);
    let top = gdk::RGBA::new(tint.red(), tint.green(), tint.blue(), TINT_TOP);
    snapshot.append_linear_gradient(
        strip,
        &graphene::Point::new(0.0, strip.y()),
        &graphene::Point::new(0.0, strip.y() + strip.height()),
        &[
            gsk::ColorStop::new(0.0, top),
            gsk::ColorStop::new(TINT_REACH, tint),
            gsk::ColorStop::new(1.0, tint),
        ],
    );
    snapshot.pop();
}

/// Float `strip` (a toolbar strip's handle, in its pane's box above the
/// content) over the content, and draw the content under it. The content
/// is the box's last child, the pane's stack; its empty page is moved
/// down out from under the strip.
pub fn install(strip: &gtk::WindowHandle) {
    let Some(pane_box) = strip.parent().and_downcast::<gtk::Box>() else {
        tracing::warn!("nnw: a toolbar strip outside its pane's box");
        return;
    };
    let Some(content) = pane_box
        .last_child()
        .filter(|c| c != strip.upcast_ref::<gtk::Widget>())
    else {
        tracing::warn!("nnw: a pane without content");
        return;
    };
    pane_box.remove(&content);
    pane_box.remove(strip);
    // What shows under the strip now is the blur over the pane's color,
    // not the band's.
    strip.remove_css_class("nnw-band");
    strip.set_valign(gtk::Align::Start);
    pane_box.append(&ScrollEdge::new(&content, strip.upcast_ref()));

    if let Some(empty) = content
        .downcast_ref::<gtk::Stack>()
        .and_then(|stack| stack.child_by_name("empty"))
    {
        empty.set_margin_top(INSET);
    }
}

// ---- The timeline's inset ------------------------------------------------

mod section_imp {
    use super::*;

    /// A list model in one section, for the spacer header.
    #[derive(Default)]
    pub struct OneSection {
        pub inner: OnceCell<gio::ListModel>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for OneSection {
        const NAME: &'static str = "NnwOneSection";
        type Type = super::OneSection;
        type Interfaces = (gio::ListModel, gtk::SectionModel);
    }

    impl ObjectImpl for OneSection {}

    impl ListModelImpl for OneSection {
        fn item_type(&self) -> glib::Type {
            self.inner().item_type()
        }

        fn n_items(&self) -> u32 {
            self.inner().n_items()
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.inner().item(position)
        }
    }

    impl SectionModelImpl for OneSection {
        fn section(&self, position: u32) -> (u32, u32) {
            let n = self.n_items();
            if position >= n { (n, u32::MAX) } else { (0, n) }
        }
    }

    impl OneSection {
        pub fn inner(&self) -> &gio::ListModel {
            self.inner.get().expect("inner model set at construction")
        }
    }
}

glib::wrapper! {
    pub struct OneSection(ObjectSubclass<section_imp::OneSection>)
        @implements gio::ListModel, gtk::SectionModel;
}

impl OneSection {
    fn new(inner: &impl IsA<gio::ListModel>) -> Self {
        let model: Self = glib::Object::new();
        let inner = inner.as_ref();
        model.imp().inner.set(inner.clone()).ok();
        let weak = model.downgrade();
        inner.connect_items_changed(move |_, position, removed, added| {
            if let Some(model) = weak.upgrade() {
                model.items_changed(position, removed, added);
            }
        });
        model
    }
}

/// The timeline's model with the layout's inset: `store` in one section,
/// whose header (see [`inset_timeline`]) is the space under the strip.
pub fn timeline_model(store: &gio::ListStore) -> gio::ListModel {
    OneSection::new(store).upcast()
}

/// Start the timeline [`INSET`] down, under a spacer that scrolls away
/// with it, and keep a newly selected row out from under the strip.
pub fn inset_timeline(list: &gtk::ListView, selection: &gtk::SingleSelection) {
    let header_factory = gtk::SignalListItemFactory::new();
    header_factory.connect_setup(|_, header| {
        let header = header
            .downcast_ref::<gtk::ListHeader>()
            .expect("ListHeader");
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_height_request(INSET);
        spacer.add_css_class("nnw-scroll-edge-spacer");
        header.set_child(Some(&spacer));
    });
    list.set_header_factory(Some(&header_factory));

    let reveal = Rc::new(Reveal::default());
    let weak = list.downgrade();
    selection.connect_selected_notify(move |selection| {
        if selection.selected() == gtk::INVALID_LIST_POSITION {
            return;
        }
        if let Some(list) = weak.upgrade() {
            reveal.after_layout(&list);
        }
    });
}

/// Show `list` from its very top, spacer and all. `scroll_to` alone lines
/// up the first row with the top edge, which is under the strip.
pub fn show_top(list: &gtk::ListView) {
    list.scroll_to(0, gtk::ListScrollFlags::NONE, None);
    if let Some(clock) = list.frame_clock() {
        return top_after_layout(list, &clock);
    }
    // The window opens once its lists are filled.
    let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
    let own = handler.clone();
    handler.set(Some(list.connect_realize(move |list| {
        if let Some(id) = own.take() {
            list.disconnect(id);
        }
        if let Some(clock) = list.frame_clock() {
            top_after_layout(list, &clock);
        }
    })));
}

fn top_after_layout(list: &gtk::ListView, clock: &gdk::FrameClock) {
    let weak = list.downgrade();
    let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
    let own = handler.clone();
    // The list turns the row into a scroll position as it is laid out.
    handler.set(Some(clock.connect_layout(move |clock| {
        let Some(id) = own.take() else {
            return;
        };
        // A row that was selected meanwhile has its own place.
        if let Some(list) = weak.upgrade()
            && let Some(scroller) = list.parent().and_downcast::<gtk::ScrolledWindow>()
            && scroller.vadjustment().value() <= f64::from(INSET)
        {
            scroller.vadjustment().set_value(0.0);
        }
        // Disconnect after this emission returns.
        let clock = clock.clone();
        glib::idle_add_local_once(move || clock.disconnect(id));
    })));
    clock.request_phase(gdk::FrameClockPhase::LAYOUT);
}

/// Scrolls the selected row out from under the strip once the list has
/// laid out (and scrolled) for the new selection.
#[derive(Default)]
struct Reveal {
    handler: RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>,
    /// Layouts left to find the row's widget in.
    tries: Cell<u8>,
}

impl Reveal {
    fn after_layout(self: &Rc<Self>, list: &gtk::ListView) {
        self.tries.set(3);
        if self.handler.borrow().is_some() {
            return;
        }
        let Some(clock) = list.frame_clock() else {
            return;
        };
        let this = Rc::downgrade(self);
        let weak = list.downgrade();
        // Connected after the window's own layout handler, so this runs
        // once everything is allocated; a scroll here is laid out again
        // before the frame is painted.
        let handler = clock.connect_layout(move |_| {
            let Some(this) = this.upgrade() else {
                return;
            };
            let found = weak.upgrade().is_none_or(|list| reveal_selected(&list));
            let tries = this.tries.get().saturating_sub(1);
            this.tries.set(tries);
            if found || tries == 0 {
                // Disconnect after this emission returns.
                let this = this.clone();
                glib::idle_add_local_once(move || this.stop());
            }
        });
        self.handler.replace(Some((clock.clone(), handler)));
        clock.request_phase(gdk::FrameClockPhase::LAYOUT);
    }

    fn stop(&self) {
        if let Some((clock, handler)) = self.handler.take() {
            clock.disconnect(handler);
        }
    }
}

/// Scroll the selected row of `list` down out from under the strip, if it
/// is (or is headed) there. False when the row has no widget yet.
fn reveal_selected(list: &gtk::ListView) -> bool {
    let Some(scroller) = list.parent().and_downcast::<gtk::ScrolledWindow>() else {
        return true;
    };
    let mut child = list.first_child();
    let row = loop {
        let Some(widget) = child else {
            return false;
        };
        if widget.is_visible() && widget.state_flags().contains(gtk::StateFlags::SELECTED) {
            break widget;
        }
        child = widget.next_sibling();
    };
    let Some(bounds) = row.compute_bounds(list) else {
        return false;
    };
    let now = scroller.vadjustment().value();
    let target = super::motion::scroll_target(&scroller);
    if let Some(value) = clear_of_strip(f64::from(bounds.y()), now, target) {
        super::motion::ease_to(&scroller, value);
    }
    true
}

/// Where to scroll so a row whose top is `top` in the list (scrolled to
/// `now`, headed to `target`) ends up below the strip: `None` when it
/// already will.
fn clear_of_strip(top: f64, now: f64, target: f64) -> Option<f64> {
    let top_there = top - (target - now);
    let inset = f64::from(INSET);
    (top_there < inset - 0.5).then(|| (target - (inset - top_there)).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_under_the_strip_scrolls_out_from_under_it() {
        // A row 20pt from the top, the list at rest at 500: scroll up by
        // the 33pt still under the strip.
        assert_eq!(clear_of_strip(20.0, 500.0, 500.0), Some(467.0));
        // Already clear, or exactly at the edge: nothing.
        assert_eq!(clear_of_strip(60.0, 500.0, 500.0), None);
        assert_eq!(clear_of_strip(53.0, 500.0, 500.0), None);
        // Easing down toward 600, where the row (now at 120) will be at
        // 20; easing up toward 400, it will be at 220, clear.
        assert_eq!(clear_of_strip(120.0, 500.0, 600.0), Some(567.0));
        assert_eq!(clear_of_strip(120.0, 500.0, 400.0), None);
        // The first row: back to the very top, spacer and all.
        assert_eq!(clear_of_strip(0.0, 53.0, 53.0), Some(0.0));
    }

    #[gtk::test]
    fn the_model_is_one_section_that_follows_the_store() {
        let store = gio::ListStore::new::<glib::Object>();
        let model = timeline_model(&store);
        let sections = model.dynamic_cast_ref::<gtk::SectionModel>().unwrap();
        assert_eq!(model.n_items(), 0);
        for _ in 0..3 {
            store.append(&glib::Object::new::<glib::Object>());
        }
        assert_eq!(model.n_items(), 3);
        assert_eq!(sections.section(0), (0, 3));
        assert_eq!(sections.section(2), (0, 3));
        assert_eq!(sections.section(3), (3, u32::MAX));
    }

    #[gtk::test]
    fn a_new_list_shows_from_its_top() {
        let store = gio::ListStore::new::<gtk::StringObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&timeline_model(&store))
            .autoselect(false)
            .can_unselect(true)
            .build();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 0);
            row.set_height_request(80);
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            item.set_child(Some(&row));
        });
        let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
        inset_timeline(&list, &selection);
        let scroller = gtk::ScrolledWindow::builder().child(&list).build();
        let window = gtk::Window::builder()
            .default_width(300)
            .default_height(400)
            .child(&scroller)
            .build();

        let settle = || {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < until {
                glib::MainContext::default().iteration(false);
            }
        };
        let fill = |rows: u32| {
            let rows: Vec<_> = (0..rows)
                .map(|n| gtk::StringObject::new(&n.to_string()))
                .collect();
            store.splice(0, store.n_items(), &rows);
            show_top(&list);
            settle();
            scroller.vadjustment().value()
        };
        fill(40);
        window.present();
        settle();
        assert_eq!(
            scroller.vadjustment().value(),
            0.0,
            "the list the window opens with"
        );
        scroller.vadjustment().set_value(900.0);
        settle();
        assert_eq!(fill(30), 0.0, "the next one, after reading far down");
        window.destroy();
    }
}
