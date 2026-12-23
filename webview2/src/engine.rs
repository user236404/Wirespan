// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! WebView2 itself: starting it, and everything said to it and heard from it.
//! What it means is up to [`crate::view`].

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::sync::OnceLock;

use gtk::glib;
use gtk::prelude::*;
use serde_json::{Value as Json, json};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, ContainsFullScreenElementChangedEventHandler,
    ContentLoadingEventHandler, ContextMenuRequestedEventHandler,
    CoreWebView2CustomSchemeRegistration, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, CursorChangedEventHandler,
    DevToolsProtocolEventReceivedEventHandler, FindMatchCountChangedEventHandler,
    FindStartCompletedHandler, MoveFocusRequestedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{E_POINTER, HWND, POINT, RECT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WS_DISABLED,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

use crate::capture::{self, Capture, Stage};
use crate::types::{LoadEvent, NavigationAction, NavigationType, PolicyDecisionType};
use crate::view::WebView;

/// The program's own schemes. WebView2 has to know them all before it
/// starts, and every web view of the program shares one WebView2.
pub(crate) const SCHEMES: [&str; 2] = ["wirespan-img", "wirespan-font"];

/// Sound and video start on their own: the pages have no script that could
/// start any, and the player's own script runs because of a click.
///
/// Text is drawn in plain gray, as GTK draws the rest of the window, and
/// not with ClearType's colored edges.
const ARGUMENTS: &str = "--autoplay-policy=no-user-gesture-required --disable-lcd-text";

/// A string WebView2 hands out.
fn string(get: impl FnOnce(*mut PWSTR) -> Result<()>) -> Result<String> {
    let mut text = PWSTR::null();
    get(&mut text)?;
    Ok(take_pwstr(text))
}

fn flag(get: impl FnOnce(*mut BOOL) -> Result<()>) -> Result<bool> {
    let mut flag = BOOL::default();
    get(&mut flag)?;
    Ok(flag.as_bool())
}

// ---- The program's WebView2 ------------------------------------------------

type Waiter = Box<dyn FnOnce(Result<ICoreWebView2Environment>)>;

enum Shared {
    Idle,
    Starting(Vec<Waiter>),
    Ready(ICoreWebView2Environment),
}

thread_local! {
    static SHARED: RefCell<Shared> = const { RefCell::new(Shared::Idle) };
}

static DATA_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Where WebView2 keeps its files. Call before the first web view exists;
/// without it they go to the temporary folder.
pub fn set_data_folder(folder: PathBuf) {
    let _ = DATA_FOLDER.set(folder);
}

/// Whether this computer has WebView2.
pub fn is_available() -> bool {
    version().is_some()
}

/// The installed WebView2's version, such as "143.0.3650.96".
pub(crate) fn version() -> Option<&'static str> {
    static VERSION: OnceLock<Option<String>> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            // SAFETY: a plain call. No folder means the installed one.
            string(|version| unsafe {
                GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), version)
            })
            .ok()
            .filter(|version| !version.is_empty())
        })
        .as_deref()
}

/// The program's WebView2, started if it isn't running.
fn environment(done: impl FnOnce(Result<ICoreWebView2Environment>) + 'static) {
    let ready = SHARED.with_borrow_mut(|shared| match shared {
        Shared::Ready(environment) => Some(environment.clone()),
        _ => None,
    });
    if let Some(environment) = ready {
        return done(Ok(environment));
    }
    let start = SHARED.with_borrow_mut(|shared| match shared {
        Shared::Starting(waiters) => {
            waiters.push(Box::new(done));
            false
        }
        _ => {
            *shared = Shared::Starting(vec![Box::new(done)]);
            true
        }
    });
    if start && let Err(error) = start_environment() {
        started(Err(error));
    }
}

fn started(result: Result<ICoreWebView2Environment>) {
    let next = match &result {
        Ok(environment) => Shared::Ready(environment.clone()),
        Err(_) => Shared::Idle,
    };
    if let Shared::Starting(waiters) = SHARED.replace(next) {
        for waiter in waiters {
            waiter(result.clone());
        }
    }
}

fn start_environment() -> Result<()> {
    let folder = DATA_FOLDER
        .get()
        .cloned()
        .unwrap_or_else(|| std::env::temp_dir().join("wirespan-webview2"));
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: nobody else has the options yet.
    unsafe {
        options.set_additional_browser_arguments(ARGUMENTS.to_owned());
        // Crash reports stay on this computer instead of going to Microsoft.
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_scheme_registrations(
            SCHEMES
                .iter()
                .map(|scheme| {
                    let scheme = CoreWebView2CustomSchemeRegistration::new((*scheme).to_owned());
                    // Secure, like https, or an https page couldn't use it.
                    scheme.set_treat_as_secure(true);
                    scheme.set_has_authority_component(true);
                    scheme.set_allowed_origins(vec!["*".to_owned()]);
                    Some(scheme.into())
                })
                .collect(),
        );
    }
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(|status, environment| {
            started(status.and_then(|()| environment.ok_or_else(|| E_POINTER.into())));
            Ok(())
        }));
    // SAFETY: a plain call; no folder means the installed WebView2.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(folder.as_os_str()),
            &options,
            &handler,
        )
    }
}

// ---- One web view ----------------------------------------------------------

/// The window WebView2 insists on having around it. Nobody sees it, and it
/// is disabled: on every click in the page WebView2 wants the keyboard for a
/// window inside of this one, and that would take it, and the look of the
/// window in front, from GTK. Windows gives a disabled one nothing.
struct Anchor(HWND);

impl Anchor {
    fn new() -> Result<Self> {
        // SAFETY: plain calls, and "STATIC" is a class every program has.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Wirespan article"),
                WS_DISABLED,
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )
        }
        .map(Self)
    }
}

impl Drop for Anchor {
    fn drop(&mut self) {
        // SAFETY: the window is this one's own.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

pub(crate) struct Engine {
    environment: ICoreWebView2Environment,
    composition: ICoreWebView2CompositionController,
    controller: ICoreWebView2Controller,
    web: ICoreWebView2,
    capture: RefCell<Option<Capture>>,
    stage: Stage,
    find: OnceCell<ICoreWebView2Find>,
    /// The addresses whose pages the program serves.
    served: RefCell<Vec<String>>,
    size: Cell<(i32, i32)>,
    /// Links that were not followed, whose end is no page's.
    stopped: RefCell<Vec<u64>>,
    /// After everything that uses it.
    _anchor: Anchor,
}

impl Engine {
    /// Start one for `view`, which hears of it through
    /// `engine_ready` or `engine_failed`. A `private` one keeps cookies and
    /// the like in memory.
    pub fn create(view: &WebView, private: bool, size: (i32, i32)) {
        let weak = view.downgrade();
        environment(move |environment| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            let begun =
                environment.and_then(|environment| Self::begin(&view, environment, private, size));
            if let Err(error) = begun {
                view.engine_failed(&error);
            }
        });
    }

    fn begin(
        view: &WebView,
        environment: ICoreWebView2Environment,
        private: bool,
        size: (i32, i32),
    ) -> Result<()> {
        let anchor = Anchor::new()?;
        let window = anchor.0;
        let maker: ICoreWebView2Environment10 = environment.cast()?;
        let weak = view.downgrade();
        let rest = Cell::new(Some((environment, anchor)));
        let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
            move |status, composition| {
                let Some((environment, anchor)) = rest.take() else {
                    return Ok(());
                };
                let made = status
                    .and_then(|()| composition.ok_or_else(|| E_POINTER.into()))
                    .and_then(|composition| Self::new(environment, anchor, composition, size));
                let Some(view) = weak.upgrade() else {
                    return Ok(());
                };
                match made.and_then(|engine| engine.attach(&view).map(|()| engine)) {
                    Ok(engine) => view.engine_ready(engine),
                    Err(error) => view.engine_failed(&error),
                }
                Ok(())
            },
        ));
        // SAFETY: plain calls.
        unsafe {
            let options = maker.CreateCoreWebView2ControllerOptions()?;
            options.SetIsInPrivateModeEnabled(private)?;
            maker.CreateCoreWebView2CompositionControllerWithOptions(window, &options, &handler)
        }
    }

    fn new(
        environment: ICoreWebView2Environment,
        anchor: Anchor,
        composition: ICoreWebView2CompositionController,
        size: (i32, i32),
    ) -> Result<Self> {
        let stage = Stage::new(size)?;
        let controller: ICoreWebView2Controller = composition.cast()?;
        // SAFETY: plain calls on objects that are alive.
        unsafe {
            composition.SetRootVisualTarget(stage.page())?;
            let scaled: ICoreWebView2Controller3 = controller.cast()?;
            scaled.SetShouldDetectMonitorScaleChanges(false)?;
            scaled.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS)?;

            let web = controller.CoreWebView2()?;
            let settings = web.Settings()?;
            settings.SetAreDevToolsEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            settings.SetIsZoomControlEnabled(false)?;
            settings.SetIsBuiltInErrorPageEnabled(false)?;
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsWebMessageEnabled(false)?;
            // Newer ones, which an older WebView2 may lack.
            if let Ok(settings) = settings.cast::<ICoreWebView2Settings3>() {
                settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
            }
            if let Ok(settings) = settings.cast::<ICoreWebView2Settings5>() {
                settings.SetIsPinchZoomEnabled(false)?;
            }
            if let Ok(settings) = settings.cast::<ICoreWebView2Settings6>() {
                settings.SetIsSwipeNavigationEnabled(false)?;
            }
            if let Ok(settings) = settings.cast::<ICoreWebView2Settings8>() {
                // SmartScreen would tell Microsoft what is being read.
                settings.SetIsReputationCheckingRequired(false)?;
            }
            Ok(Self {
                environment,
                composition,
                controller,
                web,
                capture: RefCell::default(),
                stage,
                find: OnceCell::new(),
                served: RefCell::default(),
                size: Cell::new(size),
                stopped: RefCell::default(),
                _anchor: anchor,
            })
        }
    }

    /// Hear what happens in the page, for `view`.
    fn attach(&self, view: &WebView) -> Result<()> {
        let mut token = 0;
        let web = &self.web;
        let weak = view.downgrade();
        // Every handler below runs on this thread, from its main loop.
        macro_rules! with_view {
            (|$view:ident, $args:ident| $body:expr) => {{
                let weak = weak.clone();
                Box::new(move |_, args| {
                    if let (Some($view), Some($args)) = (weak.upgrade(), args) {
                        $body
                    }
                    Ok(())
                })
            }};
        }

        // SAFETY: plain calls; WebView2 holds on to the handlers itself.
        unsafe {
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(with_view!(|view, args| {
                    let uri = string(|uri| args.Uri(uri))?;
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    let clicked = flag(|clicked| args.IsUserInitiated(clicked))?;
                    if view.may_navigate(&uri, clicked) {
                        view.emit_load_changed(LoadEvent::Started);
                    } else {
                        args.SetCancel(true)?;
                        if let Some(engine) = view.engine() {
                            engine.stopped.borrow_mut().push(id);
                        }
                    }
                })),
                &mut token,
            )?;
            web.add_ContentLoading(
                &ContentLoadingEventHandler::create(with_view!(|view, _args| {
                    view.page_replaced();
                    view.emit_load_changed(LoadEvent::Committed);
                })),
                &mut token,
            )?;
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(with_view!(|view, args| {
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    let stopped = view.engine().is_some_and(|engine| {
                        let mut stopped = engine.stopped.borrow_mut();
                        let before = stopped.len();
                        stopped.retain(|other| *other != id);
                        stopped.len() != before
                    });
                    if !stopped {
                        view.emit_load_changed(LoadEvent::Finished);
                    }
                })),
                &mut token,
            )?;
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(with_view!(|view, args| {
                    // Wirespan has no window to open it in.
                    args.SetHandled(true)?;
                    let uri = string(|uri| args.Uri(uri))?;
                    let name = args
                        .cast::<ICoreWebView2NewWindowRequestedEventArgs2>()
                        .and_then(|args| string(|name| args.Name(name)))
                        .unwrap_or_default();
                    let clicked = flag(|clicked| args.IsUserInitiated(clicked))?;
                    view.decide(
                        NavigationAction {
                            navigation_type: if clicked {
                                NavigationType::LinkClicked
                            } else {
                                NavigationType::Other
                            },
                            uri,
                            frame_name: Some(name).filter(|name| !name.is_empty()),
                        },
                        PolicyDecisionType::NewWindowAction,
                    );
                })),
                &mut token,
            )?;
            web.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(with_view!(|view, args| {
                    let request = args.Request()?;
                    let uri = string(|uri| request.Uri(uri))?;
                    let deferral = args.GetDeferral()?;
                    let weak = view.downgrade();
                    view.serve(&uri, move |answer| {
                        let engine = weak.upgrade().and_then(|view| view.engine());
                        if let Some(engine) = engine {
                            let given = engine
                                .response(answer)
                                .and_then(|response| args.SetResponse(&response));
                            if let Err(error) = given {
                                tracing::warn!(%error, "a page's request went unanswered");
                            }
                        }
                        let _ = deferral.Complete();
                    });
                })),
                &mut token,
            )?;
            for scheme in SCHEMES {
                self.serve_all_below(&format!("{scheme}://"))?;
            }

            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(with_view!(|view, args| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&mut kind)?;
                    match kind {
                        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                            SHARED.set(Shared::Idle);
                            view.engine_gone(true);
                        }
                        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                            view.engine_gone(false);
                        }
                        // WebView2 starts its other processes again itself.
                        other => tracing::info!(kind = other.0, "a WebView2 process ended"),
                    }
                })),
                &mut token,
            )?;

            {
                let weak = weak.clone();
                web.add_ContainsFullScreenElementChanged(
                    &ContainsFullScreenElementChangedEventHandler::create(Box::new(
                        move |web, _| {
                            if let (Some(view), Some(web)) = (weak.upgrade(), web) {
                                let full = flag(|full| web.ContainsFullScreenElement(full))?;
                                view.full_screen_changed(full);
                            }
                            Ok(())
                        },
                    )),
                    &mut token,
                )?;
            }
            web.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(with_view!(|view, args| {
                    args.SetHandled(true)?;
                    crate::menu::show(&view, &args)?;
                })),
                &mut token,
            )?;

            {
                let weak = weak.clone();
                self.composition.add_CursorChanged(
                    &CursorChangedEventHandler::create(Box::new(move |composition, _| {
                        if let (Some(view), Some(composition)) = (weak.upgrade(), composition) {
                            let mut id = 0;
                            composition.SystemCursorId(&mut id)?;
                            view.set_cursor_from_name(Some(crate::input::cursor_name(id)));
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
            self.controller.add_MoveFocusRequested(
                &MoveFocusRequestedEventHandler::create(with_view!(|view, args| {
                    let mut reason = COREWEBVIEW2_MOVE_FOCUS_REASON::default();
                    args.Reason(&mut reason)?;
                    args.SetHandled(true)?;
                    view.focus_leaves(reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS);
                })),
                &mut token,
            )?;

            web.GetDevToolsProtocolEventReceiver(w!("Runtime.bindingCalled"))?
                .add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(with_view!(|view, args| {
                        let message = string(|json| args.ParameterObjectAsJson(json))?;
                        view.script_called(&message);
                    })),
                    &mut token,
                )?;
        }
        Ok(())
    }

    /// Ask the program for whatever a page loads from below `address`.
    fn serve_all_below(&self, address: &str) -> Result<()> {
        // SAFETY: a plain call.
        unsafe {
            self.web
                .cast::<ICoreWebView2_22>()?
                .AddWebResourceRequestedFilterWithRequestSourceKinds(
                    &HSTRING::from(format!("{address}*")),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
        }
    }

    /// An answer to a page's request: a body and its type, or "not found".
    fn response(
        &self,
        answer: Option<(glib::Bytes, String)>,
    ) -> Result<ICoreWebView2WebResourceResponse> {
        let (status, reason, body, mime) = match &answer {
            Some((body, mime)) => (200, w!("OK"), &body[..], mime.as_str()),
            None => (404, w!("Not Found"), &[][..], "text/plain"),
        };
        // Fonts count as another site's and need its permission.
        let headers = format!(
            "Content-Type: {mime}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store"
        );
        // SAFETY: the stream has a copy of the body.
        unsafe {
            let body = SHCreateMemStream(Some(body));
            self.environment.CreateWebResourceResponse(
                body.as_ref(),
                status,
                reason,
                &HSTRING::from(headers),
            )
        }
    }

    /// Go to `uri`. With `served`, the program serves its page.
    pub fn navigate(&self, uri: &str, served: bool) -> Result<()> {
        if served && !self.served.borrow().iter().any(|known| known == uri) {
            self.serve_all_below(uri)?;
            self.served.borrow_mut().push(uri.to_owned());
        }
        // SAFETY: a plain call.
        unsafe { self.web.Navigate(&HSTRING::from(uri)) }
    }

    /// Call a method of the DevTools protocol.
    pub fn devtools(
        &self,
        method: &str,
        params: &Json,
        done: impl FnOnce(std::result::Result<Json, String>) + 'static,
    ) {
        let done = std::rc::Rc::new(Cell::new(Some(done)));
        let answer = done.clone();
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, json| {
                if let Some(done) = answer.take() {
                    let json = serde_json::from_str::<Json>(&json);
                    done(match (status, json) {
                        (Ok(()), Ok(json)) => Ok(json),
                        (Ok(()), Err(error)) => Err(error.to_string()),
                        (Err(error), json) => Err(json
                            .ok()
                            .and_then(|json| Some(json.get("message")?.as_str()?.to_owned()))
                            .unwrap_or_else(|| error.to_string())),
                    });
                }
                Ok(())
            }));
        // SAFETY: a plain call.
        let called = unsafe {
            self.web.CallDevToolsProtocolMethod(
                &HSTRING::from(method),
                &HSTRING::from(params.to_string()),
                &handler,
            )
        };
        if let Err(error) = called
            && let Some(done) = done.take()
        {
            done(Err(error.to_string()));
        }
    }

    /// The same, when nobody waits for the answer.
    pub fn tell(&self, method: &'static str, params: &Json) {
        self.devtools(method, params, move |result| {
            if let Err(error) = result {
                tracing::debug!(method, error, "a DevTools call failed");
            }
        });
    }

    // ---- The picture -------------------------------------------------------

    /// `size` in device pixels, `scale` of them to a CSS pixel.
    pub fn resize(&self, view: &WebView, size: (i32, i32), scale: f64) -> Result<()> {
        tracing::debug!(?size, scale, "the page's size");
        self.size.set(size);
        // The capture first: it lets go of the pictures it has, and the page
        // may draw itself only once at its new size.
        if self.capture.borrow().is_none() {
            let capture = Capture::start(view, &self.stage, size)?;
            self.capture.replace(Some(capture));
        }
        if let Some(capture) = self.capture.borrow().as_ref() {
            capture.resize(&self.stage, size)?;
        }
        // SAFETY: plain calls.
        unsafe {
            self.controller
                .cast::<ICoreWebView2Controller3>()?
                .SetRasterizationScale(scale)?;
            self.controller.SetBounds(RECT {
                left: 0,
                top: 0,
                right: size.0,
                bottom: size.1,
            })
        }
    }

    /// The page as it looks now, if that changed since the last call.
    pub fn picture(&self, view: &WebView) -> Option<gtk::gdk::Texture> {
        let fetched = self.capture.borrow().as_ref()?.fetch();
        match fetched {
            Ok(picture) => picture,
            Err(error) => {
                tracing::warn!(%error, "the article's picture was lost; starting over");
                self.capture.take();
                capture::forget_device();
                match Capture::start(view, &self.stage, self.size.get()) {
                    Ok(capture) => drop(self.capture.replace(Some(capture))),
                    Err(error) => tracing::error!(%error, "the article can't be shown"),
                }
                None
            }
        }
    }

    /// A page nobody sees draws nothing and takes less memory.
    pub fn set_visible(&self, visible: bool) {
        tracing::debug!(visible, "the page's visibility");
        // SAFETY: plain calls.
        unsafe {
            let _ = self.controller.SetIsVisible(visible);
            if let Ok(web) = self.web.cast::<ICoreWebView2_19>() {
                let _ = web.SetMemoryUsageTargetLevel(if visible {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                });
            }
        }
    }

    /// Which of the page's styles apply, its dark or its light ones. The
    /// profile's `SetPreferredColorScheme` changes only pages loaded later.
    pub fn set_dark(&self, dark: bool) {
        let scheme = if dark { "dark" } else { "light" };
        self.tell(
            "Emulation.setEmulatedMedia",
            &json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme }] }),
        );
    }

    // ---- The pointer, find and print ---------------------------------------

    pub fn mouse(
        &self,
        kind: COREWEBVIEW2_MOUSE_EVENT_KIND,
        held: COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS,
        data: i32,
        (x, y): (f64, f64),
    ) {
        let point = POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        };
        // SAFETY: a plain call.
        let sent = unsafe {
            self.composition
                .SendMouseInput(kind, held, data as u32, point)
        };
        if let Err(error) = sent {
            tracing::debug!(%error, kind = kind.0, "mouse input not sent");
        }
    }

    fn finder(&self, view: &WebView) -> Result<&ICoreWebView2Find> {
        if let Some(find) = self.find.get() {
            return Ok(find);
        }
        // SAFETY: plain calls.
        let find = unsafe { self.web.cast::<ICoreWebView2_28>()?.Find()? };
        let weak = view.downgrade();
        let mut token = 0;
        let handler =
            FindMatchCountChangedEventHandler::create(Box::new(move |find: Option<_>, _| {
                if let (Some(view), Some(find)) = (weak.upgrade(), find) {
                    report_matches(&view, &find)?;
                }
                Ok(())
            }));
        // SAFETY: a plain call.
        unsafe { find.add_MatchCountChanged(&handler, &mut token) }?;
        Ok(self.find.get_or_init(|| find))
    }

    pub fn find(&self, view: &WebView, text: &str, case_sensitive: bool) -> Result<()> {
        let find = self.finder(view)?.clone();
        let weak = view.downgrade();
        let found = find.clone();
        let handler = FindStartCompletedHandler::create(Box::new(move |status| {
            status?;
            if let Some(view) = weak.upgrade() {
                report_matches(&view, &found)?;
            }
            Ok(())
        }));
        // SAFETY: plain calls.
        unsafe {
            let options = self
                .environment
                .cast::<ICoreWebView2Environment15>()?
                .CreateFindOptions()?;
            options.SetFindTerm(&HSTRING::from(text))?;
            options.SetIsCaseSensitive(case_sensitive)?;
            options.SetShouldHighlightAllMatches(true)?;
            options.SetSuppressDefaultFindDialog(true)?;
            find.Start(&options, &handler)
        }
    }

    pub fn find_step(&self, forward: bool) {
        if let Some(find) = self.find.get() {
            // SAFETY: plain calls.
            let _ = unsafe {
                if forward {
                    find.FindNext()
                } else {
                    find.FindPrevious()
                }
            };
        }
    }

    pub fn find_end(&self) {
        if let Some(find) = self.find.get() {
            // SAFETY: a plain call.
            let _ = unsafe { find.Stop() };
        }
    }

    /// Windows' own print dialog. WebView2's preview would be in the page,
    /// where a GTK window can't show it whole.
    pub fn print(&self) -> Result<()> {
        // SAFETY: a plain call.
        unsafe {
            self.web
                .cast::<ICoreWebView2_16>()?
                .ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_SYSTEM)
        }
    }

    /// The first calls for a new page's sake. Those that follow can rely on
    /// them once `done` is called.
    pub fn prepare(&self, done: impl FnOnce() + 'static) {
        self.tell("Page.enable", &json!({}));
        self.devtools("Runtime.enable", &json!({}), move |result| {
            if let Err(error) = result {
                tracing::warn!(error, "WebView2 takes no scripts");
            }
            done();
        });
    }
}

fn report_matches(view: &WebView, find: &ICoreWebView2Find) -> Result<()> {
    let mut count = 0;
    // SAFETY: a plain call.
    unsafe { find.MatchCount(&mut count) }?;
    view.find_controller_of_view().found(count.max(0) as u32);
    Ok(())
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.capture.take();
        // SAFETY: a plain call.
        let _ = unsafe { self.controller.Close() };
    }
}
