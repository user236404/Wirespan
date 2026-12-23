// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Phase 18 / v2.0.0-pre4 — `WirespanArticleRenderer`. Wraps the locked-down
//! `WebKitWebView` plus its hover URL overlay in a real GObject so
//! `ArticlePaneView` can stop reaching into the WebView directly. The
//! template root is a `GtkOverlay` (with the URL `GtkLabel` as the overlay
//! child); the `WebKitWebView` is constructed in `bootstrap` against a
//! per-renderer `WebContext` and parented as the overlay's main child.
//!
//! The per-renderer `WebContext` is the architectural improvement promised
//! in `docs/viaduct/roadmap.md` Phase 18: `wirespan-img://` and `wirespan-font://` scheme
//! handlers used to be registered globally on `WebContext::default()`,
//! which leaked them into every other WebView in the process (a video's
//! own window, future preview / multi-window WebViews). With this
//! commit each `ArticleRenderer` owns its own context and registers the
//! schemes only there. A video's own window uses the default
//! context — it doesn't need our schemes.
//!
//! NetNewsWire counterpart: the `ArticleRenderer` class in `Mac/Article`
//! plus the `WebViewController` it composes.

use gtk::glib;
use gtk::glib::object::ObjectExt;
use gtk::subclass::prelude::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::sync::Arc;
use webkit6::prelude::WebViewExt;

use crate::network::ImageCache;
use crate::ui::article_renderer::{self, PageUpdate, Scroll};
use crate::ui::article_video;

/// On the article while it loads behind the opening window (`nnw.css`).
const ARRIVING: &str = "nnw-arriving";

/// How long after the window opens the article shows even if one of its
/// pictures is still on the way.
const ARRIVES_WITHIN: std::time::Duration = std::time::Duration::from_millis(400);

mod imp {
    use super::*;
    use gtk::prelude::WidgetExt;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "article_renderer_widget.ui")]
    pub struct ArticleRenderer {
        #[template_child]
        pub overlay: TemplateChild<gtk::Overlay>,
        #[template_child]
        pub url_overlay: TemplateChild<gtk::Label>,

        /// Per-renderer `WebContext`. Each `ArticleRenderer` registers its
        /// `wirespan-img://` + `wirespan-font://` handlers here, scoped to
        /// this renderer's WebView only.
        pub web_context: OnceCell<webkit6::WebContext>,
        /// Locked-down `WebKitWebView`. Constructed in `bootstrap` against
        /// `web_context` and parented as `overlay`'s main child.
        pub web_view: OnceCell<webkit6::WebView>,

        /// How many times an article has been drawn.
        pub draws: Cell<u32>,
        /// The draw that last loaded a page whole; `None` before the first
        /// and once that page is gone.
        pub loaded: Cell<Option<u32>>,
        /// Whether the page may run a video player
        /// (`article_video::unlock`).
        pub unlocked: Cell<bool>,
        /// Keeps the window a little from opening before its first article
        /// is here.
        pub launch: RefCell<Option<crate::nnw::launch::Hold>>,
        /// Pages asked for and not finished. One that a newer one replaces
        /// finishes too.
        pub loading: Cell<u32>,
        /// Called when a page updated in place has other text or styles.
        pub on_changed: OnceCell<Box<dyn Fn()>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArticleRenderer {
        const NAME: &'static str = "WirespanArticleRenderer";
        type Type = super::ArticleRenderer;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            // Phase 20c: what `adw::Bin` was for. BinLayout gives the same
            // "size to my one child" behaviour with no libadwaita.
            klass.set_layout_manager_type::<gtk::BinLayout>();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ArticleRenderer {
        // `dispose_template` lets go of the children that have a name here,
        // which the outermost one may not. Left behind, it would still
        // point to this widget once it is freed.
        fn dispose(&self) {
            self.dispose_template();
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }
    impl WidgetImpl for ArticleRenderer {}
}

glib::wrapper! {
    pub struct ArticleRenderer(ObjectSubclass<imp::ArticleRenderer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ArticleRenderer {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl ArticleRenderer {
    /// Construct the per-renderer `WebContext`, register
    /// `wirespan-img://` + `wirespan-font://` schemes on it, build the
    /// locked-down `WebKitWebView`, install the link interceptor and
    /// hover URL overlay, and parent the WebView as the overlay's main
    /// child. Call once per renderer from
    /// `ArticlePaneView::bootstrap`.
    pub fn bootstrap(&self, image_cache: Arc<ImageCache>) {
        let imp = self.imp();

        // Per-renderer WebContext. Default `WebContext::default()` is
        // shared with the video window's WebView (in
        // `article_video::VideoWindow`); registering schemes
        // there used to leak our handlers into the embed iframe. With
        // a fresh context the handlers stay scoped to *this* renderer.
        let context = webkit6::WebContext::new();
        // v2.6.14: kill WebKit's HTTP / disk cache. Articles render
        // through our `wirespan-img://` + `wirespan-font://` schemes
        // and the inner page wrapper's CSP forbids any external
        // load, so WebKit has nothing meaningful to cache. Pre-fix
        // it still wrote to `~/.cache/wirespan/WebKitCache/` (7+ MB
        // and 100+ files in a short test) and held those records
        // mmapped during runtime. `DocumentViewer` is the freedesktop
        // "no cache" preset; the `NetworkSession::new_ephemeral`
        // belt-and-braces makes sure cookies + DOM storage stay in-
        // memory too — both unused by our locked-down article view.
        context.set_cache_model(webkit6::CacheModel::DocumentViewer);
        article_renderer::install_image_uri_scheme(&context, image_cache);
        article_renderer::install_font_uri_scheme(&context);

        let network_session = webkit6::NetworkSession::new_ephemeral();
        // A video starts, with sound, on the click that asked for it. The
        // only players in the page are Wirespan's (`article_video.rs`).
        let policies = webkit6::WebsitePolicies::builder()
            .autoplay(webkit6::AutoplayPolicy::Allow)
            .build();
        crate::nnw::article::guard_text_size();
        let web_view = webkit6::WebView::builder()
            .web_context(&context)
            .network_session(&network_session)
            .website_policies(&policies)
            .vexpand(true)
            .hexpand(true)
            .build();

        article_renderer::apply_locked_down_settings(&web_view);
        crate::nnw::article::guard_generic_fonts(&web_view);
        crate::nnw::motion::smooth_article_scrolling(&web_view);

        // v3.6.0 (NNW `75755af70`, #4868): hand WebKit's UA to the media
        // downloaders so image/favicon/home-page fetches identify as the
        // same browser as the article pane. Some hosts 403 non-browser
        // agents on images. Upstream forwards only "Mozilla/"-prefixed
        // strings; anything else keeps the wirespan UA.
        if let Some(ua) = web_view.settings().and_then(|s| s.user_agent())
            && ua.starts_with("Mozilla/")
        {
            crate::network::http::set_browser_user_agent(Some(ua.to_string()));
        }

        let weak = self.downgrade();
        web_view.connect_load_changed(move |_, event| {
            let Some(renderer) = weak.upgrade() else {
                return;
            };
            if event == webkit6::LoadEvent::Finished {
                let left = renderer.imp().loading.get().saturating_sub(1);
                renderer.imp().loading.set(left);
                if left == 0 {
                    renderer.arrive();
                }
            }
        });

        article_renderer::install_link_interceptor(&web_view);
        article_renderer::install_hover_url_overlay(&web_view, &imp.url_overlay.get());

        imp.overlay
            .set_child(Some(&article_video::stage(&web_view)));

        let _ = imp.web_context.set(context);
        let _ = imp.web_view.set(web_view);
    }

    /// The web process died (crash, OOM killer). WebKitGTK respawns the
    /// process on the next load, so the pane can simply re-render the
    /// current article — without this hook a dead process leaves a
    /// permanently blank article pane (NNW `e99f23d07` /
    /// `71194c02a`). Must be called after `bootstrap`; the handler
    /// lives as long as the view.
    pub fn connect_web_process_terminated<F>(&self, f: F)
    where
        F: Fn(&Self, webkit6::WebProcessTerminationReason) + 'static,
    {
        let Some(view) = self.imp().web_view.get() else {
            tracing::warn!("connect_web_process_terminated before bootstrap");
            return;
        };
        let weak = self.downgrade();
        view.connect_web_process_terminated(move |_, status| {
            if let Some(renderer) = weak.upgrade() {
                renderer.imp().loaded.set(None);
                renderer.stop_videos();
                f(&renderer, status);
            }
        });
    }

    /// Draw an article through the NNW page-wrapper + theme pipeline.
    /// Caller is responsible for picking the theme + building the
    /// substitutions. The first article is loaded as a page; from then on
    /// that page is updated in place ([`article_renderer::update_in_place`]).
    pub fn render_themed(
        &self,
        theme: article_renderer::Theme,
        substitutions: article_renderer::ArticleSubstitutions,
        base_uri: Option<&str>,
        scroll: Scroll,
    ) {
        let imp = self.imp();
        let Some(view) = imp.web_view.get() else {
            tracing::warn!("ArticleRenderer::render_themed before bootstrap");
            return;
        };
        // The same article drawn again keeps its video playing.
        if scroll == Scroll::ToTop {
            self.stop_videos();
        }
        let draw = imp.draws.get().wrapping_add(1);
        imp.draws.set(draw);
        // The link under the pointer belonged to the page as it was.
        gtk::prelude::WidgetExt::set_visible(&imp.url_overlay.get(), false);

        let html = article_renderer::themed_page(theme, substitutions, base_uri, draw);
        let Some(loaded) = imp.loaded.get() else {
            self.load_page(draw, &html);
            return;
        };
        let weak = self.downgrade();
        let page = html.clone();
        article_renderer::update_in_place(view, loaded, &html, base_uri, scroll, move |update| {
            let Some(renderer) = weak.upgrade() else {
                return;
            };
            // A later draw has its own update on the way.
            if renderer.imp().draws.get() != draw {
                return;
            }
            match update {
                PageUpdate::Changed => {
                    if let Some(on_changed) = renderer.imp().on_changed.get() {
                        on_changed();
                    }
                }
                PageUpdate::Same => {}
                PageUpdate::NotLoaded => renderer.load_page(draw, &page),
            }
        });
    }

    /// Load `html`, the page of draw number `draw`, whole. It loads under
    /// Wirespan's own address, which is what a video's player is told, and
    /// not some article's; its `<base>` carries the article's for links.
    fn load_page(&self, draw: u32, html: &str) {
        let imp = self.imp();
        if let Some(view) = imp.web_view.get() {
            self.stop_videos();
            imp.loaded.set(Some(draw));
            imp.loading.set(imp.loading.get() + 1);
            if let Some(hold) = crate::nnw::launch::hold_picture("article") {
                imp.launch.replace(Some(hold));
                // The window opens before WebKit has drawn its first page,
                // and that comes in pieces: the text, then the pictures. So
                // the article fades in whole, or as it is after a moment.
                gtk::prelude::WidgetExt::add_css_class(&imp.overlay.get(), ARRIVING);
                let weak = self.downgrade();
                crate::nnw::launch::after(move || {
                    glib::timeout_add_local_once(ARRIVES_WITHIN, move || {
                        if let Some(renderer) = weak.upgrade() {
                            renderer.arrive();
                        }
                    });
                });
            }
            view.load_html(html, Some(&article_video::page_origin()));
        }
    }

    /// The article the window opened with is here: show it.
    fn arrive(&self) {
        let imp = self.imp();
        imp.launch.take();
        gtk::prelude::WidgetExt::remove_css_class(&imp.overlay.get(), ARRIVING);
    }

    /// Play the video linked to `href` where it stands in the article,
    /// scrolling to it with `reveal`. `done` gets whether it is there.
    pub fn play_video(
        &self,
        href: &str,
        embed: bool,
        reveal: bool,
        done: impl FnOnce(bool) + 'static,
    ) {
        let imp = self.imp();
        let Some(view) = imp.web_view.get() else {
            return done(false);
        };
        article_video::unlock(view, embed);
        let was_unlocked = imp.unlocked.replace(true);
        let draw = imp.draws.get();
        let play = serde_json::json!({ "name": "play", "href": href, "reveal": reveal });
        article_video::command(
            view,
            &play,
            glib::clone!(
                #[weak(rename_to = renderer)]
                self,
                move |answer| {
                    let playing = answer == "playing";
                    if !playing && !was_unlocked && renderer.imp().draws.get() == draw {
                        renderer.stop_videos();
                    }
                    done(playing);
                }
            ),
        );
    }

    /// The video linked to `href` left its own window: it goes on from
    /// there in the article, if it still stands there.
    pub fn return_video(&self, href: &str, playback: &article_video::Playback) {
        let imp = self.imp();
        if let (Some(view), true) = (imp.web_view.get(), imp.unlocked.get()) {
            let back = serde_json::json!({ "name": "popIn", "href": href, "state": playback });
            article_video::command(view, &back, |_| {});
        }
    }

    /// Stop the videos in the page and lock it down again.
    fn stop_videos(&self) {
        let imp = self.imp();
        if let (Some(view), true) = (imp.web_view.get(), imp.unlocked.replace(false)) {
            article_video::command(view, &serde_json::json!({ "name": "stop" }), |_| {});
            article_video::lock(view);
        }
    }

    /// Hear what the article's video players have to say.
    pub fn connect_video_message(&self, f: impl Fn(article_video::Message) + 'static) {
        if let Some(view) = self.imp().web_view.get() {
            article_video::listen(view, f);
        }
    }

    /// Call `f` when the page was updated in place and its text or styles
    /// changed; a page loaded whole reports through `load-changed`. Call
    /// once.
    pub fn connect_page_changed(&self, f: impl Fn() + 'static) {
        if self.imp().on_changed.set(Box::new(f)).is_err() {
            tracing::warn!("ArticleRenderer::connect_page_changed called twice");
        }
    }

    /// Take the article off the page. The pane shows "No article selected"
    /// over it, and the next article to open would fade in with this one
    /// still on the page.
    pub fn clear(&self) {
        let imp = self.imp();
        self.stop_videos();
        if let (Some(view), Some(_)) = (imp.web_view.get(), imp.loaded.get()) {
            article_renderer::empty_page(view);
        }
    }

    /// Load `about:blank` to free the active page state. The WebProcess
    /// itself stays attached so we don't pay the spawn cost on the next
    /// render. Used by `ArticlePaneView::idle_for_background` (Phase 17).
    pub fn idle(&self) {
        let imp = self.imp();
        if let Some(view) = imp.web_view.get() {
            self.stop_videos();
            // An update still on its way finds a newer draw and gives up.
            imp.draws.set(imp.draws.get().wrapping_add(1));
            imp.loaded.set(None);
            view.load_uri("about:blank");
        }
    }

    /// v2.2.0: present the system print dialog scoped to the current
    /// article. Wraps `webkit6::PrintOperation::run_dialog(parent)`. The
    /// printed output is exactly what the WebKit pane currently renders
    /// (theme + macros + locked-down CSP); fonts and CSS print rules are
    /// honored by the underlying GTK print backend. No-op if the
    /// renderer hasn't been bootstrapped yet.
    pub fn print(&self, parent: Option<&gtk::Window>) {
        let Some(view) = self.imp().web_view.get() else {
            tracing::warn!("ArticleRenderer::print before bootstrap");
            return;
        };
        let op = webkit6::PrintOperation::new(view);
        op.run_dialog(parent);
    }

    /// Read access to the underlying `WebKitWebView`. The window needs it
    /// to install capture-phase nav shortcuts and to move keyboard focus
    /// into the article body (Phase 19); preview / printing paths may want
    /// the raw view too.
    pub fn web_view(&self) -> Option<webkit6::WebView> {
        self.imp().web_view.get().cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::article_renderer::{
        ArticleSubstitutions, Scroll, THEMES, Theme, sanitize_and_rewrite_image_srcs, theme_by_id,
    };
    use gtk::prelude::GtkWindowExt;
    use std::time::Duration;

    /// The tests' script world.
    const WORLD: &str = "wirespan-test";
    const ICON: &str = "data:image/gif;base64,R0lGODlhAQABAAAAACw=";
    const FIRST: &str = "https://example.com/first";
    const SECOND: &str = "https://example.com/second";

    /// A renderer in a window of its own, as the article pane has it.
    fn renderer() -> (gtk::Window, ArticleRenderer) {
        let renderer = ArticleRenderer::default();
        let dir = std::env::temp_dir().join("wirespan-article-test");
        renderer.bootstrap(Arc::new(ImageCache::new(
            dir.join("favicons"),
            dir.join("images"),
        )));
        // A script of its own keeps the world, and what it knows of the
        // page's elements, from one call to the next.
        let keep = webkit6::UserScript::for_world(
            "",
            webkit6::UserContentInjectedFrames::TopFrame,
            webkit6::UserScriptInjectionTime::Start,
            WORLD,
            &[],
            &[],
        );
        let view = renderer.web_view().expect("bootstrapped");
        view.user_content_manager()
            .expect("a web view has one")
            .add_script(&keep);
        let window = gtk::Window::builder()
            .default_width(700)
            .default_height(500)
            .child(&renderer)
            .build();
        window.present();
        (window, renderer)
    }

    fn article(title: &str, url: &str, body: &str) -> ArticleSubstitutions {
        ArticleSubstitutions {
            title: title.to_owned(),
            body: sanitize_and_rewrite_image_srcs(&format!("{body}<p>End of {url}</p>")),
            preferred_link: url.to_owned(),
            feed_link_title: "The Feed".to_owned(),
            byline: "An Author".to_owned(),
            datetime_medium: "Dec 21, 2026 at 5:20 PM".to_owned(),
            avatar_src: ICON.to_owned(),
            ..Default::default()
        }
    }

    fn first() -> ArticleSubstitutions {
        let text = "<p>Some <b>bold</b> text and <i>more</i> of it.</p>".repeat(40);
        article(
            "First",
            FIRST,
            &format!("{text}<p><a href='#note'>1</a></p>"),
        )
    }

    fn second() -> ArticleSubstitutions {
        article(
            "Second <em>article</em>",
            SECOND,
            "<h2>Heading</h2><p>Other <b>text</b> with a <a href='#note'>note</a>, an \
             <a href='https://example.com/first'>older article</a> and <code>code</code>.</p>\
             <ul><li>One</li><li>Two</li></ul>",
        )
    }

    async fn run(renderer: &ArticleRenderer, script: &str) -> String {
        let view = renderer.web_view().expect("bootstrapped");
        let value = view
            .evaluate_javascript_future(script, Some(WORLD), None)
            .await
            .expect("script runs");
        value.to_str().to_string()
    }

    /// Wait until the script `check` writes gives "true". It is written
    /// anew for each try: a page may be loaded again meanwhile.
    async fn until(renderer: &ArticleRenderer, check: impl Fn() -> String) {
        for _ in 0..500 {
            if run(renderer, &check()).await == "true" {
                return;
            }
            glib::timeout_future(Duration::from_millis(10)).await;
        }
        panic!("never came true: {}", check());
    }

    /// Draw `article` and wait until it is on screen, fonts and all.
    async fn show(
        renderer: &ArticleRenderer,
        theme: Theme,
        article: ArticleSubstitutions,
        url: &str,
        scroll: Scroll,
    ) {
        renderer.render_themed(theme, article, Some(url), scroll);
        until(renderer, || {
            let loaded = renderer.imp().loaded.get().expect("a page is loaded");
            format!(
                "String(document.querySelector('meta[name=wirespan-load]')?.content === '{loaded}'
                    && document.body.textContent.includes('End of {url}')
                    && document.body.offsetHeight > 0
                    && document.readyState === 'complete'
                    && document.fonts.status === 'loaded'
                    && [...document.images].every((image) => image.complete))"
            )
        })
        .await;
    }

    /// Every element of the page with its place, its color and the
    /// address it links to.
    async fn layout(renderer: &ArticleRenderer) -> String {
        run(
            renderer,
            "[document.title, ...[...document.querySelectorAll('body, body *')].map((e) => {
                const { x, y, width, height } = e.getBoundingClientRect();
                const { color, fontFamily } = getComputedStyle(e);
                const link = e.childNodes.length ? (e.href ?? '') : '';
                return [e.nodeName, x, y, width, height, color, fontFamily, link].join(' ');
            })].join('\\n')",
        )
        .await
    }

    /// In every theme, an article drawn over another looks exactly as it
    /// does on a page of its own, links included, without another load.
    #[gtk::test]
    fn an_article_drawn_in_place_matches_a_page_of_its_own() {
        if gtk::Settings::default().is_none() {
            return; // no display
        }
        glib::MainContext::default().block_on(async {
            let (window, renderer) = renderer();
            for theme in THEMES.iter().copied() {
                renderer.imp().loaded.set(None);
                show(&renderer, theme, second(), SECOND, Scroll::ToTop).await;
                let whole = layout(&renderer).await;

                renderer.imp().loaded.set(None);
                show(&renderer, theme, first(), FIRST, Scroll::ToTop).await;
                let loaded = renderer.imp().loaded.get();
                show(&renderer, theme, second(), SECOND, Scroll::ToTop).await;
                assert_eq!(renderer.imp().loaded.get(), loaded, "{}", theme.id);
                let in_place = layout(&renderer).await;
                for (whole, in_place) in whole.lines().zip(in_place.lines()) {
                    assert_eq!(in_place, whole, "{}", theme.id);
                }
                assert_eq!(in_place.lines().count(), whole.lines().count());
                assert!(in_place.contains("https://example.com/second#note"));
            }
            window.destroy();
        });
    }

    /// The page's own idea of light or dark is what the themes' styles go
    /// by, and it has to follow the app's with every WebKitGTK.
    #[gtk::test]
    fn an_article_is_dark_when_the_app_is() {
        if gtk::Settings::default().is_none() {
            return;
        }
        glib::MainContext::default().block_on(async {
            let (window, renderer) = renderer();
            let theme = theme_by_id("default");
            show(&renderer, theme, first(), FIRST, Scroll::ToTop).await;
            for dark in [true, false, true] {
                crate::theme::tell_gtk(dark);
                until(&renderer, || {
                    format!("String(matchMedia('(prefers-color-scheme: dark)').matches === {dark})")
                })
                .await;
            }
            crate::theme::tell_gtk(false);
            window.destroy();
        });
    }

    /// What two articles share stays the very same element, and another
    /// article starts at its top; the same one stays where it was.
    #[gtk::test]
    fn only_what_differs_is_drawn_again() {
        if gtk::Settings::default().is_none() {
            return;
        }
        glib::MainContext::default().block_on(async {
            let (window, renderer) = renderer();
            let theme = theme_by_id("default");
            show(&renderer, theme, first(), FIRST, Scroll::ToTop).await;
            run(
                &renderer,
                "document.getElementById('nnwImageIcon').kept = true;
                 document.querySelector('.articleBody p').kept = true;
                 scrollTo(0, 200); ''",
            )
            .await;
            const KEPT: &str = "[document.getElementById('nnwImageIcon').kept ?? false, \
                document.querySelector('.articleBody p').kept ?? false, scrollY].join(' ')";
            assert_eq!(run(&renderer, KEPT).await, "true true 200");

            // The feed's icon arrives: the text isn't touched.
            let mut with_icon = first();
            with_icon.avatar_src = "data:image/gif;base64,R0lGODlhAgABAAAAACw=".to_owned();
            show(&renderer, theme, with_icon.clone(), FIRST, Scroll::Keep).await;
            until(&renderer, || {
                "String(document.getElementById('nnwImageIcon').src.includes('AgABAAAA'))"
                    .to_owned()
            })
            .await;
            assert_eq!(run(&renderer, KEPT).await, "false true 200");

            // Another article of the feed: its icon isn't.
            run(
                &renderer,
                "document.getElementById('nnwImageIcon').kept = true; ''",
            )
            .await;
            let mut other = second();
            other.avatar_src = with_icon.avatar_src;
            show(&renderer, theme, other, SECOND, Scroll::ToTop).await;
            assert_eq!(run(&renderer, KEPT).await, "true false 0");
            window.destroy();
        });
    }

    /// On a desktop that doesn't tell GTK how large text is.
    #[gtk::test]
    fn a_page_has_its_size_when_the_text_size_is_unknown() {
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        glib::MainContext::default().block_on(async {
            for unknown in [0, -1] {
                settings.set_gtk_xft_dpi(unknown);
                let (window, renderer) = renderer();
                show(
                    &renderer,
                    theme_by_id("default"),
                    first(),
                    FIRST,
                    Scroll::ToTop,
                )
                .await;
                assert_eq!(run(&renderer, "String(innerWidth)").await, "700");
                window.destroy();
            }
        });
        settings.reset_property("gtk-xft-dpi");
    }

    /// A cleared page holds no article to fade in again, and the next one
    /// still needs no load.
    #[gtk::test]
    fn a_cleared_page_is_empty_until_the_next_article() {
        if gtk::Settings::default().is_none() {
            return;
        }
        glib::MainContext::default().block_on(async {
            let (window, renderer) = renderer();
            let theme = theme_by_id("default");
            show(&renderer, theme, first(), FIRST, Scroll::ToTop).await;
            let loaded = renderer.imp().loaded.get();
            renderer.clear();
            assert_eq!(run(&renderer, "document.body.innerHTML").await, "");
            show(&renderer, theme, second(), SECOND, Scroll::ToTop).await;
            assert_eq!(renderer.imp().loaded.get(), loaded);
            window.destroy();
        });
    }

    /// A video plays in the article through a redraw of it and ends with
    /// it, and scripts are on only for as long.
    #[gtk::test]
    fn a_video_plays_until_its_article_goes() {
        if gtk::Settings::default().is_none() {
            return;
        }
        glib::MainContext::default().block_on(async {
            // Nothing answers at the discard port.
            const VIDEO: &str = "http://127.0.0.1:9/a.mp4";
            const PLAYER: &str = "document.querySelector('.wirespan-video')\
                ?.shadowRoot?.querySelector('.player')";
            let play = async |renderer: &ArticleRenderer, href: &str| {
                let (tell, told) = tokio::sync::oneshot::channel();
                renderer.play_video(href, false, false, move |playing| {
                    let _ = tell.send(playing);
                });
                told.await.expect("an answer")
            };
            let scripts = |renderer: &ArticleRenderer| {
                let view = renderer.web_view().expect("bootstrapped");
                webkit6::prelude::WebViewExt::settings(&view)
                    .expect("a web view has them")
                    .enables_javascript()
            };

            let (window, renderer) = renderer();
            let theme = theme_by_id("default");
            let with_video = || ArticleSubstitutions {
                // Raw, as a feed has it: drawing it makes the picture.
                body: format!(
                    "<p>Text</p><video controls src=\"{VIDEO}\"></video><p>End of {FIRST}</p>"
                ),
                ..article("A video", FIRST, "")
            };
            show(&renderer, theme, with_video(), FIRST, Scroll::ToTop).await;
            assert!(!play(&renderer, "http://127.0.0.1:9/other.mp4").await);
            assert!(!scripts(&renderer), "nothing plays");

            assert!(play(&renderer, VIDEO).await);
            assert!(scripts(&renderer));
            run(
                &renderer,
                &format!("Object.assign({PLAYER}, {{ kept: true }}); ''"),
            )
            .await;
            let kept = format!("String({PLAYER}?.kept ?? 'gone')");
            assert_eq!(run(&renderer, &kept).await, "true");

            // The feed's icon arrives.
            let mut with_icon = with_video();
            with_icon.avatar_src = "data:image/gif;base64,R0lGODlhAgABAAAAACw=".to_owned();
            show(&renderer, theme, with_icon, FIRST, Scroll::Keep).await;
            assert_eq!(run(&renderer, &kept).await, "true");
            assert!(scripts(&renderer));

            // Another article, and back.
            show(&renderer, theme, second(), SECOND, Scroll::ToTop).await;
            assert!(!scripts(&renderer));
            show(&renderer, theme, with_video(), FIRST, Scroll::ToTop).await;
            assert_eq!(run(&renderer, &kept).await, "gone");
            window.destroy();
        });
    }

    /// Articles picked faster than the first page loads: the last one is
    /// what stays on screen.
    #[gtk::test]
    fn the_last_article_picked_wins() {
        if gtk::Settings::default().is_none() {
            return;
        }
        glib::MainContext::default().block_on(async {
            let (window, renderer) = renderer();
            let theme = theme_by_id("default");
            for n in 0..6 {
                let title = format!("Quick {n}");
                renderer.render_themed(
                    theme,
                    article(&title, FIRST, "<p>Text</p>"),
                    Some(FIRST),
                    Scroll::ToTop,
                );
                if n % 2 == 1 {
                    glib::timeout_future(Duration::from_millis(3)).await;
                }
            }
            show(&renderer, theme, second(), SECOND, Scroll::ToTop).await;
            glib::timeout_future(Duration::from_millis(300)).await;
            assert_eq!(
                run(&renderer, "document.querySelector('h1').textContent").await,
                "Second article"
            );
            window.destroy();
        });
    }
}
