// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The menu a right click opens, as a GTK menu. WebView2's own would open
//! beside its invisible window.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::take_pwstr;
use windows::Win32::Foundation::POINT;
use windows::core::{BOOL, PWSTR, Result};

use crate::view::WebView;

/// What there is to do in an article, in this order: WebView2's name for it
/// and ours, with a line between the groups. WebView2 offers those that fit
/// what was clicked.
const GROUPS: [&[(&str, &str)]; 3] = [
    &[("copyLinkLocation", "Copy Link")],
    &[
        ("copyImage", "Copy Image"),
        ("copyImageLocation", "Copy Image Address"),
    ],
    &[("copy", "Copy"), ("selectAll", "Select All")],
];

/// Open the menu `args` asks for, if there is anything to put into it.
pub(crate) fn show(
    view: &WebView,
    args: &ICoreWebView2ContextMenuRequestedEventArgs,
) -> Result<()> {
    let mut offered = Vec::new();
    let mut at = POINT::default();
    // SAFETY: plain calls.
    unsafe {
        args.Location(&mut at)?;
        let items = args.MenuItems()?;
        let mut count = 0;
        items.Count(&mut count)?;
        for index in 0..count {
            let item = items.GetValueAtIndex(index)?;
            let (mut name, mut id, mut enabled) = (PWSTR::null(), 0, BOOL::default());
            item.Name(&mut name)?;
            item.CommandId(&mut id)?;
            item.IsEnabled(&mut enabled)?;
            if enabled.as_bool() {
                offered.push((take_pwstr(name), id));
            }
        }
    }

    let menu = gio::Menu::new();
    for group in GROUPS {
        let section = gio::Menu::new();
        for (name, label) in group {
            if let Some((_, id)) = offered.iter().find(|(offered, _)| offered == name) {
                let item = gio::MenuItem::new(Some(label), None);
                item.set_action_and_target_value(Some("page.do"), Some(&id.to_variant()));
                section.append_item(&item);
            }
        }
        if section.n_items() > 0 {
            menu.append_section(None, &section);
        }
    }
    if menu.n_items() == 0 {
        return Ok(());
    }

    // WebView2 carries out the command once the deferral is complete.
    // SAFETY: a plain call.
    let deferral = Rc::new(Cell::new(Some(unsafe { args.GetDeferral() }?)));
    let answer = {
        let args = args.clone();
        move |id: i32| {
            if let Some(deferral) = deferral.take() {
                // SAFETY: plain calls, made once.
                unsafe {
                    let _ = args.SetSelectedCommandId(id);
                    let _ = deferral.Complete();
                }
            }
        }
    };
    let action = gio::SimpleAction::new("do", Some(glib::VariantTy::INT32));
    let chosen = answer.clone();
    action.connect_activate(move |_, id| {
        if let Some(id) = id.and_then(|id| id.get::<i32>()) {
            chosen(id);
        }
    });
    let actions = gio::SimpleActionGroup::new();
    actions.add_action(&action);

    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.insert_action_group("page", Some(&actions));
    let (x, y) = view.device_to_own((at.x, at.y));
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x, y, 1, 1)));
    popover.set_parent(view);
    popover.connect_closed(move |popover| {
        // The chosen action is carried out after this.
        let popover = popover.clone();
        let answer = answer.clone();
        glib::idle_add_local_once(move || {
            answer(-1);
            if popover.parent().is_some() {
                popover.unparent();
            }
        });
    });
    popover.popup();
    Ok(())
}
