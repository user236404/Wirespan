// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::ffi::c_void;

use gtk::glib;
use gtk::glib::thread_guard::ThreadGuard;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
    PowerUnregisterSuspendResumeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};

type Heard = std::sync::Arc<ThreadGuard<Box<dyn Fn(bool)>>>;

pub struct Subscription {
    handle: HPOWERNOTIFY,
    /// What Windows has a pointer to.
    _parameters: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
    _heard: Box<Heard>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Windows waits for a call that is under way.
        // SAFETY: the handle is this one's own.
        let _ = unsafe { PowerUnregisterSuspendResumeNotification(self.handle) };
    }
}

pub async fn follow(heard: impl Fn(bool) + 'static) -> Option<Subscription> {
    let heard: Box<Heard> = Box::new(Heard::new(ThreadGuard::new(Box::new(heard))));
    let parameters = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power_changed),
        Context: std::ptr::from_ref::<Heard>(&heard).cast_mut().cast(),
    });
    let mut handle = std::ptr::null_mut();
    // SAFETY: the parameters and what they point to stay where they are
    // until the subscription is dropped.
    let registered = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            HANDLE(std::ptr::from_ref(&*parameters).cast_mut().cast()),
            &mut handle,
        )
    };
    if registered != ERROR_SUCCESS {
        tracing::warn!(?registered, "sleep and wake aren't followed");
        return None;
    }
    Some(Subscription {
        handle: HPOWERNOTIFY(handle as isize),
        _parameters: parameters,
        _heard: heard,
    })
}

/// # Safety
/// Windows calls it, on a thread of its own, with the context it was given.
unsafe extern "system" fn power_changed(
    context: *const c_void,
    change: u32,
    _setting: *const c_void,
) -> u32 {
    let asleep = match change {
        PBT_APMSUSPEND => true,
        PBT_APMRESUMEAUTOMATIC => false,
        _ => return 0,
    };
    // SAFETY: see `follow`.
    let heard = unsafe { &*context.cast::<Heard>() }.clone();
    glib::idle_add_once(move || heard.get_ref()(asleep));
    0
}
