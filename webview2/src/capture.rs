// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The off-screen page's picture, as GTK textures.
//!
//! WebView2 draws into a visual that is in no window. Windows' screen
//! capture watches that visual and hands over a picture each time it
//! changes, so a page at rest costs nothing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::UI::Composition::{Compositor, ContainerVisual};
use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::core::{Error, Interface, Ref, Result};
use windows_numerics::Vector2;

use crate::view::WebView;

/// The graphics card's side of things, one for all web views.
#[derive(Clone)]
struct Device {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

thread_local! {
    static COMPOSITOR: RefCell<Option<Compositor>> = const { RefCell::new(None) };
    static DEVICE: RefCell<Option<Device>> = const { RefCell::new(None) };
    /// Where the frames of each running capture go. Windows may release its
    /// handler for them on a thread of its own, so that one has only the
    /// number of its entry here.
    static RUNNING: RefCell<HashMap<u32, (glib::WeakRef<WebView>, Waiting)>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

fn compositor() -> Result<Compositor> {
    if let Some(compositor) = COMPOSITOR.with_borrow(Clone::clone) {
        return Ok(compositor);
    }
    // The compositor and the capture's events need a dispatcher queue, which
    // GTK's main loop serves. It stays for good. If this fails there is one.
    // SAFETY: the options are what the function wants.
    unsafe {
        let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        });
        if let Ok(queue) = queue {
            std::mem::forget(queue);
        }
    }
    let compositor = Compositor::new()?;
    COMPOSITOR.set(Some(compositor.clone()));
    Ok(compositor)
}

fn device() -> Result<Device> {
    if let Some(device) = DEVICE.with_borrow(Clone::clone) {
        return Ok(device);
    }
    let mut failure = Error::from(E_FAIL);
    // The second one is Windows' software renderer.
    for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let (mut device, mut context) = (None, None);
        // SAFETY: both pointers are to places that wait for the result.
        let made = unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        match (made, device, context) {
            (Ok(()), Some(device), Some(context)) => {
                let dxgi: IDXGIDevice = device.cast()?;
                // SAFETY: a plain call.
                let winrt = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }?.cast()?;
                let device = Device {
                    device,
                    context,
                    winrt,
                };
                DEVICE.set(Some(device.clone()));
                return Ok(device);
            }
            (Err(error), ..) => failure = error,
            _ => {}
        }
    }
    Err(failure)
}

/// The place WebView2 draws a page into.
///
/// Windows starts a capture over when the size of what is captured changes,
/// and what the page draws meanwhile is missing from the pictures, sometimes
/// for good. So the captured place is larger than the page and grows in
/// steps, and a picture is the page's part of it.
pub(crate) struct Stage {
    /// What is captured. A visual that something else draws into can't be.
    root: ContainerVisual,
    page: ContainerVisual,
    room: Cell<(i32, i32)>,
}

/// How much the captured place grows at a time, in pixels.
const STEP: i32 = 512;

impl Stage {
    pub fn new(size: (i32, i32)) -> Result<Self> {
        let compositor = compositor()?;
        let stage = Self {
            root: compositor.CreateContainerVisual()?,
            page: compositor.CreateContainerVisual()?,
            room: Cell::default(),
        };
        stage.root.Children()?.InsertAtTop(&stage.page)?;
        stage.resize(size)?;
        Ok(stage)
    }

    pub fn page(&self) -> &ContainerVisual {
        &self.page
    }

    /// Give the page this size, and say how large a place is captured now.
    fn resize(&self, size: (i32, i32)) -> Result<(i32, i32)> {
        let vector = |(width, height): (i32, i32)| Vector2 {
            X: width as f32,
            Y: height as f32,
        };
        let steps = |length: i32| (length.max(1) + STEP - 1) / STEP * STEP;
        let room = self.room.get();
        let room = (room.0.max(steps(size.0)), room.1.max(steps(size.1)));
        if self.room.replace(room) != room {
            self.root.SetSize(vector(room))?;
            self.show_again();
        }
        self.page.SetSize(vector(size))?;
        Ok(room)
    }

    /// Have pictures taken once the capture has started over: a change that
    /// nobody can see, and back.
    fn show_again(&self) {
        for (after, opacity) in [(100, 0.999), (400, 1.0)] {
            let root = self.root.clone();
            glib::timeout_add_local_once(Duration::from_millis(after), move || {
                let _ = root.SetOpacity(opacity);
            });
        }
    }
}

type Waiting = Rc<RefCell<Option<Direct3D11CaptureFrame>>>;

/// A running capture of a [`Stage`].
pub(crate) struct Capture {
    number: u32,
    device: Device,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// The newest picture, not fetched yet.
    waiting: Waiting,
    /// Where the processor can read a picture, and its size.
    staging: RefCell<Option<(ID3D11Texture2D, u32, u32)>>,
    /// The page's size, and that of the whole picture.
    size: Cell<(i32, i32)>,
    room: Cell<(i32, i32)>,
}

/// Keep the newest of the frames in `pool` and have the view draw it.
fn frames_arrived(number: u32, pool: &Direct3D11CaptureFramePool) -> Result<()> {
    let Some((view, waiting)) = RUNNING.with_borrow(|running| running.get(&number).cloned()) else {
        return Ok(());
    };
    while let Ok(frame) = pool.TryGetNextFrame() {
        tracing::trace!(size = ?frame.ContentSize(), "a picture of the page");
        if let Some(older) = waiting.replace(Some(frame)) {
            older.Close()?;
        }
    }
    if let Some(view) = view.upgrade() {
        view.queue_draw();
    }
    Ok(())
}

fn size_of_pool((width, height): (i32, i32)) -> SizeInt32 {
    SizeInt32 {
        Width: width,
        Height: height,
    }
}

impl Capture {
    /// Capture `stage` and have `view` drawn whenever it changes.
    pub fn start(view: &WebView, stage: &Stage, size: (i32, i32)) -> Result<Self> {
        let device = device()?;
        let item = GraphicsCaptureItem::CreateFromVisual(&stage.root)?;
        let pool = Direct3D11CaptureFramePool::Create(
            &device.winrt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size_of_pool(stage.room.get()),
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        // Neither is ours to have on every Windows, and neither matters for
        // a visual.
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIsBorderRequired(false);

        let number = NEXT.get();
        NEXT.set(number.wrapping_add(1));
        // Called on this thread, which made the pool.
        pool.FrameArrived(&TypedEventHandler::new(
            move |pool: Ref<Direct3D11CaptureFramePool>, _| frames_arrived(number, pool.ok()?),
        ))?;
        let waiting = Waiting::default();
        RUNNING.with_borrow_mut(|running| {
            running.insert(number, (view.downgrade(), waiting.clone()));
        });
        let capture = Self {
            number,
            device,
            pool,
            session,
            waiting,
            staging: RefCell::default(),
            size: Cell::new(size),
            room: stage.room.clone(),
        };
        capture.session.StartCapture()?;
        Ok(capture)
    }

    pub fn resize(&self, stage: &Stage, size: (i32, i32)) -> Result<()> {
        if self.size.replace(size) == size {
            return Ok(());
        }
        let room = stage.resize(size)?;
        if self.room.replace(room) != room {
            self.pool.Recreate(
                &self.device.winrt,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size_of_pool(room),
            )?;
        }
        Ok(())
    }

    /// The newest picture, if there is one that wasn't fetched yet.
    pub fn fetch(&self) -> Result<Option<gdk::Texture>> {
        let Some(frame) = self.waiting.take() else {
            return Ok(None);
        };
        let texture = self.read(&frame);
        frame.Close()?;
        texture.map(Some)
    }

    fn read(&self, frame: &Direct3D11CaptureFrame) -> Result<gdk::Texture> {
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let Device {
            device, context, ..
        } = &self.device;
        // SAFETY: the surface is a texture, and the memory Windows maps is
        // read before it is let go of.
        unsafe {
            let picture: ID3D11Texture2D = access.GetInterface()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            picture.GetDesc(&mut desc);
            let (width, height) = self.size.get();
            let width = (width.max(1) as u32).min(desc.Width);
            let height = (height.max(1) as u32).min(desc.Height);

            let mut staging = self.staging.borrow_mut();
            if staging
                .as_ref()
                .is_none_or(|(_, w, h)| (*w, *h) != (width, height))
            {
                let readable = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                    ..desc
                };
                let mut made = None;
                device.CreateTexture2D(&readable, None, Some(&mut made))?;
                *staging = made.map(|made| (made, width, height));
            }
            let Some((copy, ..)) = staging.as_ref() else {
                return Err(E_FAIL.into());
            };
            let page = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: width,
                bottom: height,
                back: 1,
            };
            context.CopySubresourceRegion(copy, 0, 0, 0, 0, &picture, 0, Some(&page));
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let stride = map.RowPitch as usize;
            let len = stride * (height as usize - 1) + width as usize * 4;
            let pixels = std::slice::from_raw_parts(map.pData.cast::<u8>(), len);
            let bytes = glib::Bytes::from(pixels);
            context.Unmap(copy, 0);
            Ok(gdk::MemoryTexture::new(
                width as i32,
                height as i32,
                gdk::MemoryFormat::B8g8r8a8Premultiplied,
                &bytes,
                stride,
            )
            .upcast())
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        RUNNING.with_borrow_mut(|running| running.remove(&self.number));
        let _ = self.session.Close();
        let _ = self.pool.Close();
        if let Some(frame) = self.waiting.take() {
            let _ = frame.Close();
        }
    }
}

/// The graphics card went away (a new driver, a computer that slept): the
/// next capture starts with it anew.
pub(crate) fn forget_device() {
    DEVICE.set(None);
}
