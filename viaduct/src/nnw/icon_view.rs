// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

//! `IconView` (Mac/MainWindow/IconView.swift): a fixed square that draws
//! a feed icon centred and scaled down to fit, never up, with 4pt
//! corners. Its CSS background is the backdrop `IconView.draw` fills; the
//! row decides when to show it (the `nnw-icon-backdrop` class).
//!
//! A `GtkPicture` would ask for the texture's own size, so a wide logo
//! would widen the row; this widget always measures its fixed side.

use std::cell::{Cell, RefCell};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene, gsk};

/// `IconView.commonInit`: `layer.cornerRadius = 4`.
const CORNER_RADIUS: f32 = 4.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct IconView {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub side: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for IconView {
        const NAME: &'static str = "NnwIconView";
        type Type = super::IconView;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("nnw-icon");
        }
    }

    impl ObjectImpl for IconView {}

    impl WidgetImpl for IconView {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let side = self.side.get();
            (side, side, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(texture) = self.texture.borrow().clone() else {
                return;
            };
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let rect = image_rect(
                (texture.width() as f32, texture.height() as f32),
                (width, height),
            );
            let bounds = graphene::Rect::new(0.0, 0.0, width, height);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, CORNER_RADIUS));
            snapshot.append_scaled_texture(&texture, gsk::ScalingFilter::Trilinear, &rect);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct IconView(ObjectSubclass<imp::IconView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl IconView {
    pub fn new(side: i32) -> Self {
        let view: Self = glib::Object::new();
        view.imp().side.set(side);
        view
    }

    pub fn set_texture(&self, texture: Option<&gdk::Texture>) {
        self.imp().texture.replace(texture.cloned());
        self.queue_draw();
    }
}

/// `IconView.rectForImageView`: the image scaled by at most 1 to fit the
/// view, centred on whole points.
fn image_rect(image: (f32, f32), view: (f32, f32)) -> graphene::Rect {
    let (iw, ih) = image;
    let (vw, vh) = view;
    if iw <= 0.0 || ih <= 0.0 {
        return graphene::Rect::zero();
    }
    let factor = (vw / iw).min(vh / ih).min(1.0);
    let (w, h) = (iw * factor, ih * factor);
    graphene::Rect::new(((vw - w) / 2.0).floor(), ((vh - h) / 2.0).floor(), w, h)
}

/// Whether the drawn image leaves part of the view's height uncovered
/// (`IconView.hasExposedVerticalBackground`).
pub fn leaves_height_uncovered(image: (i32, i32), side: i32) -> bool {
    image_rect((image.0 as f32, image.1 as f32), (side as f32, side as f32)).height() < side as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_icons_are_not_scaled_up() {
        let r = image_rect((16.0, 16.0), (48.0, 48.0));
        assert_eq!(
            (r.x(), r.y(), r.width(), r.height()),
            (16.0, 16.0, 16.0, 16.0)
        );
    }

    #[test]
    fn wide_logos_fit_the_width_and_centre_vertically() {
        let r = image_rect((200.0, 100.0), (48.0, 48.0));
        assert_eq!(
            (r.x(), r.y(), r.width(), r.height()),
            (0.0, 12.0, 48.0, 24.0)
        );
        assert!(leaves_height_uncovered((200, 100), 48));
        assert!(!leaves_height_uncovered((96, 96), 48));
    }
}
