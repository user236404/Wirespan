// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! WebKitGTK's smaller types.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::view::WebView;

/// What a script gave back.
#[derive(Clone, Debug)]
pub struct Value(serde_json::Value);

impl Value {
    pub(crate) fn new(value: serde_json::Value) -> Self {
        Self(value)
    }

    /// As JavaScript's `String()` writes it.
    pub fn to_str(&self) -> glib::GString {
        match &self.0 {
            serde_json::Value::String(text) => text.as_str().into(),
            other => other.to_string().into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadEvent {
    Started,
    Committed,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebProcessTerminationReason {
    Crashed,
    TerminatedByApi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheModel {
    DocumentViewer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoplayPolicy {
    Allow,
}

// ---- Navigation ------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyDecisionType {
    NavigationAction,
    NewWindowAction,
    Response,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationType {
    LinkClicked,
    FormSubmitted,
    BackForward,
    Reload,
    Other,
}

#[derive(Clone, Debug)]
pub struct URIRequest(String);

impl URIRequest {
    pub fn uri(&self) -> Option<glib::GString> {
        Some(self.0.as_str().into())
    }
}

#[derive(Clone, Debug)]
pub struct NavigationAction {
    pub(crate) navigation_type: NavigationType,
    pub(crate) uri: String,
    /// The `target` of a link that opens a new window.
    pub(crate) frame_name: Option<String>,
}

impl NavigationAction {
    pub fn navigation_type(&self) -> NavigationType {
        self.navigation_type
    }

    pub fn request(&self) -> Option<URIRequest> {
        Some(URIRequest(self.uri.clone()))
    }

    pub fn frame_name(&self) -> Option<glib::GString> {
        self.frame_name.as_deref().map(Into::into)
    }
}

/// Whether to go where a link leads. Every decision here is about that.
#[derive(Debug)]
pub struct PolicyDecision {
    navigation: NavigationPolicyDecision,
    ignored: Cell<bool>,
}

#[derive(Debug)]
pub struct NavigationPolicyDecision {
    action: NavigationAction,
}

impl PolicyDecision {
    pub(crate) fn new(action: NavigationAction) -> Self {
        Self {
            navigation: NavigationPolicyDecision { action },
            ignored: Cell::new(false),
        }
    }

    pub(crate) fn ignored(&self) -> bool {
        self.ignored.get()
    }

    /// `T` is always [`NavigationPolicyDecision`].
    pub fn downcast_ref<T>(&self) -> Option<&T>
    where
        Self: AsRef<T>,
    {
        Some(self.as_ref())
    }
}

impl AsRef<NavigationPolicyDecision> for PolicyDecision {
    fn as_ref(&self) -> &NavigationPolicyDecision {
        &self.navigation
    }
}

impl NavigationPolicyDecision {
    pub fn navigation_action(&self) -> Option<NavigationAction> {
        Some(self.action.clone())
    }
}

pub trait PolicyDecisionExt {
    /// Don't go there.
    fn ignore(&self);
}

impl PolicyDecisionExt for PolicyDecision {
    fn ignore(&self) {
        self.ignored.set(true);
    }
}

/// What is under the pointer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HitTestResult {
    pub(crate) link: Option<String>,
}

impl HitTestResult {
    pub fn context_is_link(&self) -> bool {
        self.link.is_some()
    }

    pub fn link_uri(&self) -> Option<glib::GString> {
        self.link.as_deref().map(Into::into)
    }
}

// ---- Sessions and schemes --------------------------------------------------

/// Where cookies and the like are kept. This one keeps them in memory.
#[derive(Clone, Debug)]
pub struct NetworkSession(());

impl NetworkSession {
    pub fn new_ephemeral() -> Self {
        Self(())
    }
}

/// WebView2 decides about autoplay for the whole program, and there it is
/// allowed: no page has a script that could start anything.
#[derive(Clone, Debug)]
pub struct WebsitePolicies(());

pub struct WebsitePoliciesBuilder(());

impl WebsitePolicies {
    pub fn builder() -> WebsitePoliciesBuilder {
        WebsitePoliciesBuilder(())
    }
}

impl WebsitePoliciesBuilder {
    pub fn autoplay(self, _policy: AutoplayPolicy) -> Self {
        self
    }

    pub fn build(self) -> WebsitePolicies {
        WebsitePolicies(())
    }
}

pub(crate) type SchemeHandler = Rc<dyn Fn(&URISchemeRequest)>;

/// The schemes a web view can load from the program.
#[derive(Clone, Default)]
pub struct WebContext {
    pub(crate) schemes: Rc<RefCell<HashMap<String, SchemeHandler>>>,
}

impl WebContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// WebView2 keeps nothing on disk for a view with a
    /// [`NetworkSession::new_ephemeral`].
    pub fn set_cache_model(&self, _model: CacheModel) {}

    /// Answer the requests for `scheme`, which has to be one of
    /// `engine::SCHEMES`.
    pub fn register_uri_scheme(&self, scheme: &str, answer: impl Fn(&URISchemeRequest) + 'static) {
        debug_assert!(crate::engine::SCHEMES.contains(&scheme), "{scheme}");
        self.schemes
            .borrow_mut()
            .insert(scheme.to_owned(), Rc::new(answer));
    }

    pub fn security_manager(&self) -> Option<SecurityManager> {
        Some(SecurityManager(()))
    }
}

/// All of `engine::SCHEMES` count as secure.
pub struct SecurityManager(());

impl SecurityManager {
    pub fn register_uri_scheme_as_secure(&self, _scheme: &str) {}
}

/// The answer to a request: a body and its MIME type, or nothing.
type Answer = Box<dyn FnOnce(Option<(glib::Bytes, String)>)>;

/// A request for something from one of the program's own schemes.
#[derive(Clone)]
pub struct URISchemeRequest {
    uri: String,
    view: glib::WeakRef<WebView>,
    answer: Rc<RefCell<Option<Answer>>>,
}

impl URISchemeRequest {
    pub(crate) fn new(uri: String, view: &WebView, answer: Answer) -> Self {
        Self {
            uri,
            view: view.downgrade(),
            answer: Rc::new(RefCell::new(Some(answer))),
        }
    }

    pub fn uri(&self) -> Option<glib::GString> {
        Some(self.uri.as_str().into())
    }

    pub fn web_view(&self) -> Option<WebView> {
        self.view.upgrade()
    }

    /// Answer with what `stream` holds, `len` bytes of it.
    pub fn finish(&self, stream: &impl IsA<gio::InputStream>, len: i64, mime: Option<&str>) {
        let body = stream.read_bytes(len.max(0) as usize, gio::Cancellable::NONE);
        if let Some(answer) = self.answer.take() {
            answer(
                body.ok()
                    .map(|body| (body, mime.unwrap_or("application/octet-stream").to_owned())),
            );
        }
    }

    pub fn finish_error(&self, _error: &mut glib::Error) {
        if let Some(answer) = self.answer.take() {
            answer(None);
        }
    }
}

impl Drop for URISchemeRequest {
    /// The page would wait forever for one that was never answered.
    fn drop(&mut self) {
        if Rc::strong_count(&self.answer) == 1
            && let Some(answer) = self.answer.take()
        {
            answer(None);
        }
    }
}

// ---- Scripts ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserContentInjectedFrames {
    TopFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserScriptInjectionTime {
    Start,
}

/// A script that runs in every page.
#[derive(Clone, Debug)]
pub struct UserScript {
    pub(crate) source: String,
    pub(crate) world: String,
}

impl UserScript {
    pub fn for_world(
        source: &str,
        _frames: UserContentInjectedFrames,
        _time: UserScriptInjectionTime,
        world: &str,
        _allow_list: &[&str],
        _block_list: &[&str],
    ) -> Self {
        Self {
            source: source.to_owned(),
            world: world.to_owned(),
        }
    }
}

type MessageHandler = Rc<dyn Fn(&UserContentManager, &Value)>;

/// The scripts of a web view and what they send to the program.
#[derive(Clone)]
pub struct UserContentManager {
    view: glib::WeakRef<WebView>,
    handlers: Rc<RefCell<Vec<(String, MessageHandler)>>>,
}

impl UserContentManager {
    pub(crate) fn new(view: &WebView) -> Self {
        Self {
            view: view.downgrade(),
            handlers: Rc::default(),
        }
    }

    pub fn connect_script_message_received(
        &self,
        name: Option<&str>,
        heard: impl Fn(&Self, &Value) + 'static,
    ) {
        self.handlers
            .borrow_mut()
            .push((name.unwrap_or_default().to_owned(), Rc::new(heard)));
    }

    /// Let scripts in `world` post to `name`.
    pub fn register_script_message_handler(&self, name: &str, world: Option<&str>) -> bool {
        let Some(view) = self.view.upgrade() else {
            return false;
        };
        view.add_message_handler(name, world.unwrap_or_default());
        true
    }

    pub fn add_script(&self, script: &UserScript) {
        if let Some(view) = self.view.upgrade() {
            view.add_user_script(script);
        }
    }

    pub(crate) fn received(&self, name: &str, message: serde_json::Value) {
        let handlers: Vec<_> = self
            .handlers
            .borrow()
            .iter()
            .filter(|(own, _)| own == name)
            .map(|(_, heard)| heard.clone())
            .collect();
        let message = Value::new(message);
        for heard in handlers {
            heard(self, &message);
        }
    }
}

// ---- Printing --------------------------------------------------------------

pub struct PrintOperation(WebView);

impl PrintOperation {
    pub fn new(view: &WebView) -> Self {
        Self(view.clone())
    }

    /// Show Windows' print dialog.
    pub fn run_dialog(&self, _parent: Option<&gtk::Window>) {
        self.0.print();
    }
}
