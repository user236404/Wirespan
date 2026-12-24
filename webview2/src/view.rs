// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! The web view as a GTK widget.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use serde_json::{Value as Json, json};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MOUSE_EVENT_KIND, COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS,
};

use crate::engine::Engine;
use crate::find::FindController;
use crate::input;
use crate::settings::Settings;
use crate::types::*;

/// The script world of what this widget itself wants to know of a page.
const OWN_WORLD: &str = "wirespan-view";

/// The address of the link at a point, or null.
const LINK_AT: &str = "((x, y) => {
    let at = document.elementFromPoint(x, y);
    while (at?.shadowRoot) {
        const inner = at.shadowRoot.elementFromPoint(x, y);
        if (!inner || inner === at) break;
        at = inner;
    }
    const link = at?.closest?.('a[href]');
    return typeof link?.href === 'string' ? link.href : null;
})";

/// Whether something in the page has the keyboard focus that isn't a link:
/// a player.
const PLAYER_FOCUSED: &str = "(() => {
    const at = document.activeElement;
    return !!at && at !== document.body && at !== document.documentElement && at.localName !== 'a';
})()";

/// The page's size before the widget has one.
const FIRST_SIZE: (i32, i32) = (800, 600);

type ScriptResult = Result<Json, String>;

struct Script {
    /// Its place in the order they were asked for.
    number: u64,
    source: String,
    world: Option<String>,
    /// It was sent to a page that went away before it could run.
    again: bool,
    done: Box<dyn FnOnce(ScriptResult)>,
}

/// A script world of the page on display.
#[derive(Clone, Copy)]
enum World {
    Asked,
    Known(i64),
}

enum Load {
    Html { html: String, address: String },
    Address(String),
}

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Idle,
    Starting,
    Ready,
    Closed,
}

type Handlers<F> = RefCell<Vec<Rc<F>>>;
type LoadChanged = dyn Fn(&WebView, LoadEvent);
type DecidePolicy = dyn Fn(&WebView, &PolicyDecision, PolicyDecisionType) -> bool;
type TargetChanged = dyn Fn(&WebView, &HitTestResult, u32);
type Terminated = dyn Fn(&WebView, WebProcessTerminationReason);

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct WebView {
        pub(super) state: Cell<State>,
        pub(super) engine: RefCell<Option<Rc<Engine>>>,
        pub(super) context: RefCell<WebContext>,
        /// Cookies and the like stay in memory.
        pub(super) private: Cell<bool>,
        pub(super) settings: OnceCell<Settings>,
        pub(super) content: OnceCell<UserContentManager>,
        pub(super) finder: OnceCell<FindController>,

        /// To load once WebView2 runs.
        pub(super) next: RefCell<Option<Load>>,
        /// The page the program serves, and under which address.
        pub(super) page: RefCell<Option<(String, glib::Bytes)>>,
        /// Loads the program asked for that haven't begun, and those that
        /// haven't ended.
        pub(super) beginning: RefCell<Vec<String>>,
        pub(super) unfinished: Cell<u32>,

        pub(super) scripts: RefCell<VecDeque<Script>>,
        pub(super) script_number: Cell<u64>,
        pub(super) worlds: RefCell<HashMap<String, World>>,
        /// Counts the pages.
        pub(super) page_number: Cell<u32>,
        /// The names scripts can post to, and in which world.
        pub(super) message_handlers: RefCell<Vec<(String, String)>>,
        pub(super) user_scripts: RefCell<Vec<UserScript>>,

        pub(super) picture: RefCell<Option<gdk::Texture>>,
        /// The size last told to WebView2, in device pixels, and how many
        /// of them there are to a CSS pixel.
        pub(super) size: Cell<((i32, i32), f64)>,
        pub(super) pointer: Cell<Option<(f64, f64)>>,
        /// Whether the page is being asked what is under the pointer, and
        /// whether the pointer moved on since.
        pub(super) asking: Cell<bool>,
        pub(super) ask_again: Cell<bool>,
        pub(super) target: RefCell<HitTestResult>,
        pub(super) full_screen: Cell<bool>,
        pub(super) player_focused: Cell<bool>,
        pub(super) theme_handlers: RefCell<Vec<glib::SignalHandlerId>>,

        pub(super) load_changed: Handlers<LoadChanged>,
        pub(super) decide_policy: Handlers<DecidePolicy>,
        pub(super) target_changed: Handlers<TargetChanged>,
        pub(super) terminated: Handlers<Terminated>,
        pub(super) enter_fullscreen: Handlers<dyn Fn(&super::WebView) -> bool>,
        pub(super) leave_fullscreen: Handlers<dyn Fn(&super::WebView) -> bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WebView {
        const NAME: &'static str = "WirespanWebView2";
        type Type = super::WebView;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("webview");
        }
    }

    impl ObjectImpl for WebView {
        fn constructed(&self) {
            self.parent_constructed();
            let view = self.obj();
            view.set_focusable(true);
            view.set_overflow(gtk::Overflow::Hidden);
            input::connect(&view);
            view.follow_theme();
        }

        fn dispose(&self) {
            let view = self.obj();
            view.shut_down();
            if let Some(settings) = gtk::Settings::default() {
                for handler in self.theme_handlers.take() {
                    settings.disconnect(handler);
                }
            }
            while let Some(child) = view.first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for WebView {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            let view = self.obj();
            view.fit();
            let mut child = view.first_child();
            while let Some(widget) = child {
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.present();
                }
                child = widget.next_sibling();
            }
        }

        fn map(&self) {
            self.parent_map();
            let view = self.obj();
            view.fit();
            if let Some(engine) = view.engine() {
                engine.set_visible(true);
            }
        }

        fn unmap(&self) {
            if let Some(engine) = self.obj().engine() {
                engine.set_visible(false);
            }
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let view = self.obj();
            if let Some(engine) = view.engine()
                && let Some(picture) = engine.picture(&view)
            {
                self.picture.replace(Some(picture));
            }
            // At its own size, also while the widget already has another.
            if let Some(picture) = self.picture.borrow().as_ref() {
                let scale = self.size.get().1.max(f64::MIN_POSITIVE) as f32;
                snapshot.append_texture(
                    picture,
                    &graphene::Rect::new(
                        0.0,
                        0.0,
                        picture.width() as f32 / scale,
                        picture.height() as f32 / scale,
                    ),
                );
            }
        }
    }
}

glib::wrapper! {
    pub struct WebView(ObjectSubclass<imp::WebView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for WebView {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// Everything the caller can set about a new [`WebView`].
#[derive(Default)]
pub struct WebViewBuilder {
    context: Option<WebContext>,
    private: bool,
    hexpand: bool,
    vexpand: bool,
}

impl WebViewBuilder {
    pub fn web_context(mut self, context: &WebContext) -> Self {
        self.context = Some(context.clone());
        self
    }

    pub fn network_session(mut self, _session: &NetworkSession) -> Self {
        self.private = true;
        self
    }

    pub fn website_policies(self, _policies: &WebsitePolicies) -> Self {
        self
    }

    pub fn hexpand(mut self, expand: bool) -> Self {
        self.hexpand = expand;
        self
    }

    pub fn vexpand(mut self, expand: bool) -> Self {
        self.vexpand = expand;
        self
    }

    pub fn build(self) -> WebView {
        let view = WebView::default();
        let imp = view.imp();
        if let Some(context) = self.context {
            imp.context.replace(context);
        }
        imp.private.set(self.private);
        view.set_hexpand(self.hexpand);
        view.set_vexpand(self.vexpand);
        view
    }
}

/// WebKitGTK's `WebKitWebView`.
pub trait WebViewExt {
    fn settings(&self) -> Option<Settings>;
    fn user_content_manager(&self) -> Option<UserContentManager>;
    fn find_controller(&self) -> Option<FindController>;
    /// Show `html` as the page at `base_uri`.
    fn load_html(&self, html: &str, base_uri: Option<&str>);
    fn load_uri(&self, uri: &str);
    /// End the page and everything that runs for it. Nothing can be loaded
    /// afterwards.
    fn try_close(&self);
    fn evaluate_javascript(
        &self,
        script: &str,
        world: Option<&str>,
        source_uri: Option<&str>,
        cancellable: Option<&gio::Cancellable>,
        done: impl FnOnce(Result<Value, glib::Error>) + 'static,
    );
    fn evaluate_javascript_future(
        &self,
        script: &str,
        world: Option<&str>,
        source_uri: Option<&str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, glib::Error>> + 'static>>;
    fn connect_load_changed(&self, f: impl Fn(&WebView, LoadEvent) + 'static);
    fn connect_decide_policy(
        &self,
        f: impl Fn(&WebView, &PolicyDecision, PolicyDecisionType) -> bool + 'static,
    );
    fn connect_mouse_target_changed(&self, f: impl Fn(&WebView, &HitTestResult, u32) + 'static);
    fn connect_web_process_terminated(
        &self,
        f: impl Fn(&WebView, WebProcessTerminationReason) + 'static,
    );
    fn connect_enter_fullscreen(&self, f: impl Fn(&WebView) -> bool + 'static);
    fn connect_leave_fullscreen(&self, f: impl Fn(&WebView) -> bool + 'static);
}

fn error(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}

impl WebViewExt for WebView {
    fn settings(&self) -> Option<Settings> {
        let settings = self.imp().settings.get_or_init(|| Settings::new(self));
        Some(settings.clone())
    }

    fn user_content_manager(&self) -> Option<UserContentManager> {
        let content = self
            .imp()
            .content
            .get_or_init(|| UserContentManager::new(self));
        Some(content.clone())
    }

    fn find_controller(&self) -> Option<FindController> {
        Some(self.find_controller_of_view())
    }

    fn load_html(&self, html: &str, base_uri: Option<&str>) {
        self.load(Load::Html {
            html: html.to_owned(),
            address: base_uri.unwrap_or("https://page.invalid/").to_owned(),
        });
    }

    fn load_uri(&self, uri: &str) {
        self.load(Load::Address(uri.to_owned()));
    }

    fn try_close(&self) {
        self.shut_down();
    }

    fn evaluate_javascript(
        &self,
        script: &str,
        world: Option<&str>,
        _source_uri: Option<&str>,
        _cancellable: Option<&gio::Cancellable>,
        done: impl FnOnce(Result<Value, glib::Error>) + 'static,
    ) {
        self.run_script(script, world, move |result| {
            done(result.map(Value::new).map_err(|message| error(&message)));
        });
    }

    fn evaluate_javascript_future(
        &self,
        script: &str,
        world: Option<&str>,
        _source_uri: Option<&str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, glib::Error>> + 'static>> {
        let (script, world) = (script.to_owned(), world.map(str::to_owned));
        Box::pin(gio::GioFuture::new(self, move |view, _, answer| {
            view.evaluate_javascript(&script, world.as_deref(), None, None, move |result| {
                answer.resolve(result);
            });
        }))
    }

    fn connect_load_changed(&self, f: impl Fn(&WebView, LoadEvent) + 'static) {
        self.imp().load_changed.borrow_mut().push(Rc::new(f));
    }

    fn connect_decide_policy(
        &self,
        f: impl Fn(&WebView, &PolicyDecision, PolicyDecisionType) -> bool + 'static,
    ) {
        self.imp().decide_policy.borrow_mut().push(Rc::new(f));
    }

    fn connect_mouse_target_changed(&self, f: impl Fn(&WebView, &HitTestResult, u32) + 'static) {
        self.imp().target_changed.borrow_mut().push(Rc::new(f));
    }

    fn connect_web_process_terminated(
        &self,
        f: impl Fn(&WebView, WebProcessTerminationReason) + 'static,
    ) {
        self.imp().terminated.borrow_mut().push(Rc::new(f));
    }

    fn connect_enter_fullscreen(&self, f: impl Fn(&WebView) -> bool + 'static) {
        self.imp().enter_fullscreen.borrow_mut().push(Rc::new(f));
    }

    fn connect_leave_fullscreen(&self, f: impl Fn(&WebView) -> bool + 'static) {
        self.imp().leave_fullscreen.borrow_mut().push(Rc::new(f));
    }
}

impl WebView {
    pub fn builder() -> WebViewBuilder {
        WebViewBuilder::default()
    }

    pub(crate) fn engine(&self) -> Option<Rc<Engine>> {
        self.imp().engine.borrow().clone()
    }

    pub(crate) fn find_controller_of_view(&self) -> FindController {
        self.imp()
            .finder
            .get_or_init(|| FindController::new(self))
            .clone()
    }

    // ---- Starting and ending -----------------------------------------------

    /// Start WebView2 for this view, unless it is.
    fn start(&self) {
        let imp = self.imp();
        if imp.state.get() == State::Idle {
            imp.state.set(State::Starting);
            let (size, _) = self.wanted_size();
            Engine::create(self, imp.private.get(), size);
        }
    }

    pub(crate) fn engine_ready(&self, engine: Engine) {
        let imp = self.imp();
        if imp.state.get() != State::Starting {
            return;
        }
        let engine = Rc::new(engine);
        imp.engine.replace(Some(engine.clone()));
        engine.set_visible(self.is_mapped());
        imp.size.set(Default::default());
        self.fit();
        self.apply_theme();
        let weak = self.downgrade();
        engine.prepare(move || {
            if let Some(view) = weak.upgrade() {
                view.prepared();
            }
        });
    }

    /// WebView2 answers: tell it everything it missed.
    fn prepared(&self) {
        let imp = self.imp();
        if imp.state.get() != State::Starting {
            return;
        }
        imp.state.set(State::Ready);
        if let Some(settings) = WebViewExt::settings(self) {
            self.apply_scripting(settings.enables_javascript());
        }
        self.set_page_focused(self.has_focus());
        for (name, world) in imp.message_handlers.borrow().iter() {
            self.tell_message_handler(name, world);
        }
        for script in imp.user_scripts.borrow().iter() {
            self.tell_user_script(script);
        }
        if let Some(load) = imp.next.take() {
            self.begin(load);
        }
        self.run_scripts();
    }

    pub(crate) fn engine_failed(&self, reason: &windows::core::Error) {
        tracing::error!(%reason, "WebView2 didn't start, so there are no articles to see");
        let imp = self.imp();
        if imp.state.get() == State::Closed {
            return;
        }
        // The next load tries again.
        imp.state.set(State::Idle);
        imp.engine.take();
        self.give_up(&reason.message());
    }

    /// WebView2 ended by itself: all of it, or only what runs the page.
    pub(crate) fn engine_gone(&self, all: bool) {
        tracing::warn!(all, "WebView2 ended by itself");
        let imp = self.imp();
        if imp.state.get() == State::Closed {
            return;
        }
        if all {
            if let Some(engine) = imp.engine.take() {
                drop_later(engine);
            }
            imp.state.set(State::Idle);
        }
        self.page_replaced();
        self.give_up("the page's process ended");
        let handlers = imp.terminated.borrow().clone();
        for f in handlers {
            f(self, WebProcessTerminationReason::Crashed);
        }
    }

    /// Nothing that was asked for will come.
    fn give_up(&self, reason: &str) {
        let imp = self.imp();
        for script in imp.scripts.take() {
            (script.done)(Err(reason.to_owned()));
        }
        imp.next.take();
        imp.beginning.take();
        for _ in 0..imp.unfinished.take() {
            self.emit(LoadEvent::Finished);
        }
    }

    fn shut_down(&self) {
        let imp = self.imp();
        imp.state.set(State::Closed);
        imp.scripts.take();
        imp.picture.take();
        if let Some(engine) = imp.engine.take() {
            // A page that asks for this is waiting for the answer.
            drop_later(engine);
        }
    }

    // ---- Loading -----------------------------------------------------------

    fn load(&self, load: Load) {
        let imp = self.imp();
        if imp.state.get() == State::Closed {
            return;
        }
        imp.unfinished.set(imp.unfinished.get() + 1);
        if imp.state.get() == State::Ready {
            self.begin(load);
        } else {
            imp.next.replace(Some(load));
            self.start();
        }
    }

    fn begin(&self, load: Load) {
        let imp = self.imp();
        let Some(engine) = self.engine() else {
            return;
        };
        let (address, served) = match load {
            Load::Html { html, address } => {
                let markup = WebViewExt::settings(self)
                    .is_none_or(|settings| settings.enables_javascript_markup());
                let html = if markup { html } else { without_scripts(&html) };
                let html = glib::Bytes::from_owned(html.into_bytes());
                imp.page.replace(Some((address.clone(), html)));
                (address, true)
            }
            Load::Address(address) => {
                imp.page.take();
                (address, false)
            }
        };
        imp.beginning.borrow_mut().push(address.clone());
        if let Err(reason) = engine.navigate(&address, served) {
            tracing::error!(%reason, address, "the page can't be loaded");
            self.give_up(&reason.message());
        }
    }

    /// Whether the page may go to `uri`, which it does because of a click
    /// if `clicked`.
    pub(crate) fn may_navigate(&self, uri: &str, clicked: bool) -> bool {
        let imp = self.imp();
        let own = {
            let mut beginning = imp.beginning.borrow_mut();
            let own = beginning.iter().position(|address| address == uri);
            // An earlier one that hasn't begun by now never will.
            own.map(|index| beginning.drain(..=index)).is_some()
        };
        own || self.decide(
            NavigationAction {
                navigation_type: if clicked {
                    NavigationType::LinkClicked
                } else {
                    NavigationType::Other
                },
                uri: uri.to_owned(),
                frame_name: None,
            },
            PolicyDecisionType::NavigationAction,
        )
    }

    /// Ask the program about a navigation.
    pub(crate) fn decide(&self, action: NavigationAction, kind: PolicyDecisionType) -> bool {
        let decision = PolicyDecision::new(action);
        let handlers = self.imp().decide_policy.borrow().clone();
        for f in handlers {
            if f(self, &decision, kind) {
                break;
            }
        }
        !decision.ignored()
    }

    /// What `uri` holds, for the page.
    pub(crate) fn serve(
        &self,
        uri: &str,
        answer: impl FnOnce(Option<(glib::Bytes, String)>) + 'static,
    ) {
        let imp = self.imp();
        let page = imp
            .page
            .borrow()
            .as_ref()
            .filter(|(address, _)| address == uri)
            .map(|(_, html)| html.clone());
        if let Some(html) = page {
            return answer(Some((html, "text/html; charset=utf-8".to_owned())));
        }
        let scheme = uri.split_once(':').map_or("", |(scheme, _)| scheme);
        let handler = imp.context.borrow().schemes.borrow().get(scheme).cloned();
        match handler {
            Some(handler) => handler(&URISchemeRequest::new(
                uri.to_owned(),
                self,
                Box::new(answer),
            )),
            None => answer(None),
        }
    }

    pub(crate) fn emit_load_changed(&self, event: LoadEvent) {
        if event != LoadEvent::Finished {
            return self.emit(event);
        }
        // Every load ends once. WebView2 says nothing of one that a later
        // one replaced before it began.
        let imp = self.imp();
        let ended = if imp.beginning.borrow().is_empty() {
            imp.unfinished.take().max(1)
        } else {
            imp.unfinished.set(imp.unfinished.get().saturating_sub(1));
            1
        };
        for _ in 0..ended {
            self.emit(LoadEvent::Finished);
        }
    }

    fn emit(&self, event: LoadEvent) {
        tracing::debug!(?event, "load");
        let handlers = self.imp().load_changed.borrow().clone();
        for f in handlers {
            f(self, event);
        }
    }

    // ---- Scripts -----------------------------------------------------------

    /// Another page is on display: what is known of the one before is void.
    pub(crate) fn page_replaced(&self) {
        let imp = self.imp();
        imp.page_number.set(imp.page_number.get().wrapping_add(1));
        imp.worlds.borrow_mut().clear();
        imp.player_focused.set(false);
        self.run_scripts();
    }

    fn run_script(
        &self,
        source: &str,
        world: Option<&str>,
        done: impl FnOnce(ScriptResult) + 'static,
    ) {
        let imp = self.imp();
        if imp.state.get() == State::Closed {
            return done(Err("the web view is closed".to_owned()));
        }
        let number = imp.script_number.get();
        imp.script_number.set(number + 1);
        imp.scripts.borrow_mut().push_back(Script {
            number,
            source: source.to_owned(),
            world: world.map(str::to_owned),
            again: false,
            done: Box::new(done),
        });
        self.start();
        self.run_scripts();
    }

    /// Send the waiting scripts to the page, in order, as far as their
    /// worlds are known.
    fn run_scripts(&self) {
        let imp = self.imp();
        if imp.state.get() != State::Ready {
            return;
        }
        while let Some(engine) = self.engine() {
            let Some(world) = imp.scripts.borrow().front().map(|next| next.world.clone()) else {
                return;
            };
            let context = match &world {
                None => None,
                Some(name) => {
                    let known = imp.worlds.borrow().get(name).copied();
                    match known {
                        Some(World::Known(id)) => Some(id),
                        Some(World::Asked) => return,
                        None => return self.ask_for_world(name),
                    }
                }
            };
            let Some(script) = imp.scripts.borrow_mut().pop_front() else {
                return;
            };
            let mut params = json!({ "expression": script.source, "returnByValue": true });
            if let Some(context) = context {
                params["contextId"] = json!(context);
            }
            let weak = self.downgrade();
            engine.devtools("Runtime.evaluate", &params, move |result| {
                let view = weak.upgrade();
                match (result, view) {
                    // A script's own mistakes are part of an answer. This is
                    // the page having gone away.
                    (Err(_), Some(view)) if !script.again => view.run_again(script),
                    (result, _) => (script.done)(result.and_then(outcome)),
                }
            });
        }
    }

    /// The page `script` was sent to went away first; the one that replaced
    /// it gets it.
    fn run_again(&self, mut script: Script) {
        let imp = self.imp();
        script.again = true;
        if let Some(world) = &script.world {
            imp.worlds.borrow_mut().remove(world);
        }
        {
            let mut scripts = imp.scripts.borrow_mut();
            let place = scripts.partition_point(|other| other.number < script.number);
            scripts.insert(place, script);
        }
        self.run_scripts();
    }

    fn ask_for_world(&self, name: &str) {
        let imp = self.imp();
        let Some(engine) = self.engine() else {
            return;
        };
        imp.worlds
            .borrow_mut()
            .insert(name.to_owned(), World::Asked);
        let page = imp.page_number.get();
        let name = name.to_owned();
        let weak = self.downgrade();
        engine.devtools("Page.getFrameTree", &json!({}), move |tree| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            let frame = tree.and_then(|tree| {
                let id = &tree["frameTree"]["frame"]["id"];
                id.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "there is no page".to_owned())
            });
            let (frame, engine) = match (frame, view.engine()) {
                (Ok(frame), Some(engine)) => (frame, engine),
                (Err(reason), _) => return view.world_is(page, &name, Err(reason)),
                (_, None) => return,
            };
            let params = json!({ "frameId": frame, "worldName": name });
            engine.devtools("Page.createIsolatedWorld", &params, move |made| {
                if let Some(view) = weak.upgrade() {
                    let id = made.and_then(|made| {
                        made["executionContextId"]
                            .as_i64()
                            .ok_or_else(|| "there is no script world".to_owned())
                    });
                    view.world_is(page, &name, id);
                }
            });
        });
    }

    fn world_is(&self, page: u32, name: &str, id: Result<i64, String>) {
        let imp = self.imp();
        if imp.page_number.get() != page {
            // Of a page that is gone. Whoever still needs it asks again.
            return self.run_scripts();
        }
        match id {
            Ok(id) => {
                imp.worlds
                    .borrow_mut()
                    .insert(name.to_owned(), World::Known(id));
                let handlers = imp.message_handlers.borrow();
                let names: Vec<_> = handlers
                    .iter()
                    .filter(|(_, world)| world == name)
                    .map(|(name, _)| name.as_str())
                    .collect();
                if let (false, Some(engine)) = (names.is_empty(), self.engine()) {
                    let script = format!(
                        "globalThis.webkit = {{ messageHandlers: Object.fromEntries({}.map(\
                         (name) => [name, {{ postMessage: (message) => \
                         globalThis[`__${{name}}`](String(message)) }}])) }}; 0",
                        json!(names)
                    );
                    engine.tell(
                        "Runtime.evaluate",
                        &json!({ "expression": script, "contextId": id }),
                    );
                }
            }
            Err(reason) => {
                imp.worlds.borrow_mut().remove(name);
                let failed = imp.scripts.borrow_mut().pop_front();
                if let Some(script) = failed {
                    (script.done)(Err(reason));
                }
            }
        }
        self.run_scripts();
    }

    pub(crate) fn add_message_handler(&self, name: &str, world: &str) {
        let imp = self.imp();
        imp.message_handlers
            .borrow_mut()
            .push((name.to_owned(), world.to_owned()));
        if imp.state.get() == State::Ready {
            self.tell_message_handler(name, world);
        }
    }

    fn tell_message_handler(&self, name: &str, world: &str) {
        if let Some(engine) = self.engine() {
            engine.tell(
                "Runtime.addBinding",
                &json!({ "name": format!("__{name}"), "executionContextName": world }),
            );
        }
    }

    /// `Runtime.bindingCalled`: a script posted something.
    pub(crate) fn script_called(&self, message: &str) {
        let Ok(message) = serde_json::from_str::<Json>(message) else {
            return;
        };
        if let (Some(name), Some(content)) = (
            message["name"]
                .as_str()
                .and_then(|name| name.strip_prefix("__")),
            self.user_content_manager(),
        ) {
            content.received(name, message["payload"].clone());
        }
    }

    pub(crate) fn add_user_script(&self, script: &UserScript) {
        let imp = self.imp();
        imp.user_scripts.borrow_mut().push(script.clone());
        if imp.state.get() == State::Ready {
            self.tell_user_script(script);
        }
    }

    fn tell_user_script(&self, script: &UserScript) {
        if let Some(engine) = self.engine() {
            engine.tell(
                "Page.addScriptToEvaluateOnNewDocument",
                &json!({ "source": script.source, "worldName": script.world }),
            );
        }
    }

    // ---- Settings ----------------------------------------------------------

    /// Whether the page's own scripts run. The program's always do.
    pub(crate) fn apply_scripting(&self, on: bool) {
        if let (State::Ready, Some(engine)) = (self.imp().state.get(), self.engine()) {
            engine.tell(
                "Emulation.setScriptExecutionDisabled",
                &json!({ "value": !on }),
            );
        }
    }

    /// Dark or light, as GTK is.
    fn follow_theme(&self) {
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        let mut handlers = self.imp().theme_handlers.borrow_mut();
        for name in [SCHEME, "gtk-application-prefer-dark-theme"] {
            if settings.find_property(name).is_some() {
                handlers.push(settings.connect_notify_local(
                    Some(name),
                    glib::clone!(
                        #[weak(rename_to = view)]
                        self,
                        move |_, _| view.apply_theme()
                    ),
                ));
            }
        }
    }

    fn apply_theme(&self) {
        if let (Some(settings), Some(engine)) = (gtk::Settings::default(), self.engine()) {
            engine.set_dark(is_dark(&settings));
        }
    }

    // ---- The picture -------------------------------------------------------

    /// The size the page should have in device pixels, and how many of them
    /// make a CSS pixel.
    fn wanted_size(&self) -> ((i32, i32), f64) {
        let scale = self
            .native()
            .and_then(|native| native.surface())
            .map_or(1.0, |surface| surface.scale());
        let (width, height) = match (self.width(), self.height()) {
            (0, _) | (_, 0) => FIRST_SIZE,
            size => size,
        };
        let device = |length: i32| ((f64::from(length) * scale).round() as i32).max(1);
        ((device(width), device(height)), scale)
    }

    /// Give the page the widget's size.
    fn fit(&self) {
        let Some(engine) = self.engine() else {
            return;
        };
        let (size, scale) = self.wanted_size();
        if self.imp().size.replace((size, scale)) != (size, scale)
            && let Err(reason) = engine.resize(self, size, scale)
        {
            tracing::error!(%reason, "the article can't be shown at its size");
        }
    }

    /// A point in device pixels, in the widget's own.
    pub(crate) fn device_to_own(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let scale = self.wanted_size().1;
        let own = |at: i32| (f64::from(at) / scale) as i32;
        (own(x), own(y))
    }

    // ---- The pointer and the keys ------------------------------------------

    pub(crate) fn send_mouse(
        &self,
        kind: COREWEBVIEW2_MOUSE_EVENT_KIND,
        held: COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS,
        data: i32,
        (x, y): (f64, f64),
    ) {
        if let Some(engine) = self.engine() {
            let scale = self.wanted_size().1;
            engine.mouse(kind, held, data, (x * scale, y * scale));
        }
    }

    pub(crate) fn pointer(&self) -> Option<(f64, f64)> {
        self.imp().pointer.get()
    }

    /// The pointer is at a point of the widget, or somewhere else.
    pub(crate) fn pointer_at(&self, at: Option<(f64, f64)>) {
        let imp = self.imp();
        imp.pointer.set(at);
        if imp.asking.get() {
            imp.ask_again.set(true);
        } else {
            self.look_for_link();
        }
    }

    fn look_for_link(&self) {
        let imp = self.imp();
        let Some((x, y)) = imp.pointer.get() else {
            return self.target_is(None);
        };
        if imp.state.get() != State::Ready {
            return;
        }
        imp.asking.set(true);
        let weak = self.downgrade();
        let script = format!("{LINK_AT}({x}, {y})");
        self.run_script(&script, Some(OWN_WORLD), move |result| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            let imp = view.imp();
            imp.asking.set(false);
            if imp.ask_again.take() {
                return view.look_for_link();
            }
            let link = result.ok();
            view.target_is(link.as_ref().and_then(Json::as_str));
        });
    }

    fn target_is(&self, link: Option<&str>) {
        let imp = self.imp();
        let target = HitTestResult {
            link: link.map(str::to_owned),
        };
        if imp.target.replace(target.clone()) != target {
            let handlers = imp.target_changed.borrow().clone();
            for f in handlers {
                f(self, &target, 0);
            }
        }
    }

    /// A button was let go of over the page: a player may have the keys now.
    pub(crate) fn clicked(&self) {
        self.look_for_player();
    }

    fn look_for_player(&self) {
        let scripted = WebViewExt::settings(self).is_some_and(|s| s.enables_javascript());
        if !scripted {
            self.imp().player_focused.set(false);
            return;
        }
        let weak = self.downgrade();
        self.run_script(PLAYER_FOCUSED, Some(OWN_WORLD), move |result| {
            if let Some(view) = weak.upgrade() {
                let focused = matches!(result, Ok(Json::Bool(true)));
                view.imp().player_focused.set(focused);
            }
        });
    }

    /// Whether something in the page takes any key.
    pub(crate) fn takes_all_keys(&self) -> bool {
        self.imp().player_focused.get()
    }

    pub(crate) fn send_key(&self, event: &Json) {
        if let Some(engine) = self.engine() {
            engine.tell("Input.dispatchKeyEvent", event);
            if event["key"] == "Tab" {
                self.look_for_player();
            }
        }
    }

    /// Whether the page looks and acts as if it had the keyboard focus.
    pub(crate) fn set_page_focused(&self, focused: bool) {
        if let (State::Ready, Some(engine)) = (self.imp().state.get(), self.engine()) {
            engine.tell(
                "Emulation.setFocusEmulationEnabled",
                &json!({ "enabled": focused }),
            );
        }
    }

    /// Tab went past the page's last link, or back past its first.
    pub(crate) fn focus_leaves(&self, back: bool) {
        self.emit_move_focus(if back {
            gtk::DirectionType::TabBackward
        } else {
            gtk::DirectionType::TabForward
        });
    }

    // ---- Full screen, find and print ---------------------------------------

    pub(crate) fn full_screen_changed(&self, on: bool) {
        let imp = self.imp();
        if imp.full_screen.replace(on) != on {
            let handlers = if on {
                &imp.enter_fullscreen
            } else {
                &imp.leave_fullscreen
            };
            let handlers = handlers.borrow().clone();
            for f in handlers {
                if f(self) {
                    break;
                }
            }
        }
    }

    pub(crate) fn is_full_screen(&self) -> bool {
        self.imp().full_screen.get()
    }

    pub(crate) fn leave_full_screen(&self) {
        self.run_script("document.exitFullscreen(); 0", Some(OWN_WORLD), |_| {});
    }

    pub(crate) fn find(&self, text: &str, case_sensitive: bool) {
        if let Some(engine) = self.engine()
            && let Err(reason) = engine.find(self, text, case_sensitive)
        {
            tracing::warn!(%reason, "find in the article failed");
            self.find_controller_of_view().found(0);
        }
    }

    pub(crate) fn find_step(&self, forward: bool) {
        if let Some(engine) = self.engine() {
            engine.find_step(forward);
        }
    }

    pub(crate) fn find_end(&self) {
        if let Some(engine) = self.engine() {
            engine.find_end();
        }
    }

    pub(crate) fn print(&self) {
        if let Some(engine) = self.engine()
            && let Err(reason) = engine.print()
        {
            tracing::warn!(%reason, "the article can't be printed");
        }
    }
}

/// WebView2 must not be closed while it is calling.
fn drop_later(engine: Rc<Engine>) {
    glib::idle_add_local_once(move || drop(engine));
}

/// `html` without its `<script>` elements, which WebKit leaves out as it
/// reads a page that may have none.
fn without_scripts(html: &str) -> String {
    // The same length, so what is found in one is in the same place in the
    // other.
    let lower = html.to_ascii_lowercase();
    let mut kept = String::with_capacity(html.len());
    let mut from = 0;
    let mut at = 0;
    while let Some(found) = lower[at..].find("<script") {
        let start = at + found;
        let name_end = start + "<script".len();
        at = name_end;
        if !lower[name_end..].starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        {
            continue;
        }
        kept.push_str(&html[from..start]);
        let end = lower[name_end..]
            .find("</script")
            .and_then(|close| Some(close + lower[name_end + close..].find('>')? + 1));
        from = end.map_or(html.len(), |end| name_end + end);
        at = from;
    }
    kept.push_str(&html[from..]);
    kept
}

/// What `Runtime.evaluate` answered: the script's value, or its exception.
fn outcome(answer: Json) -> ScriptResult {
    if let Some(details) = answer.get("exceptionDetails") {
        let text = details["exception"]["description"]
            .as_str()
            .or(details["text"].as_str());
        return Err(text.unwrap_or("the script failed").to_owned());
    }
    let result = &answer["result"];
    Ok(match result.get("value") {
        Some(value) => value.clone(),
        None => result["unserializableValue"]
            .as_str()
            .unwrap_or("undefined")
            .into(),
    })
}

/// GTK's dark mode setting since 4.20.
const SCHEME: &str = "gtk-interface-color-scheme";

fn is_dark(settings: &gtk::Settings) -> bool {
    if settings.find_property(SCHEME).is_some() {
        let value = settings.property_value(SCHEME);
        if let Some((_, scheme)) = glib::EnumValue::from_value(&value) {
            return scheme.nick() == "dark";
        }
    }
    settings.is_gtk_application_prefer_dark_theme()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_loses_its_script_elements_and_nothing_else() {
        let page = "<p>É</p><SCRIPT type=\"text/javascript\">a('</p>')</Script ><b>x</b>";
        assert_eq!(without_scripts(page), "<p>É</p><b>x</b>");
        let text = "<p>a <scripture> and &lt;script&gt;</p>";
        assert_eq!(without_scripts(text), text);
        assert_eq!(without_scripts("<p>x</p><script>never ends"), "<p>x</p>");
        assert_eq!(
            without_scripts("<script></script>y<script/>z</script>"),
            "y"
        );
    }

    #[test]
    fn a_script_answers_with_its_value_or_its_exception() {
        let value = |json| outcome(json).map(|value| Value::new(value).to_str().to_string());
        assert_eq!(
            value(json!({ "result": { "type": "string", "value": "same" } })),
            Ok("same".to_owned())
        );
        assert_eq!(
            value(json!({ "result": { "type": "number", "value": 700 } })),
            Ok("700".to_owned())
        );
        assert_eq!(
            value(json!({ "result": { "type": "undefined" } })),
            Ok("undefined".to_owned())
        );
        assert_eq!(
            value(json!({
                "result": {},
                "exceptionDetails": {
                    "text": "Uncaught",
                    "exception": { "description": "TypeError: no" },
                },
            })),
            Err("TypeError: no".to_owned())
        );
    }
}
