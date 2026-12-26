//! One controller owns one browser session. Keep the controller in your MAUI view,
//! render its element, and drive navigation through the asynchronous methods.
mod bridge;
mod browser;
pub use browser::*;
#[cfg(any(
    windows,
    target_os = "freebsd",
    all(target_os = "linux", not(target_env = "ohos"))
))]
mod desktop;
use anyhow::{Context as _, Result, ensure};
#[cfg(target_os = "macos")]
use maui::Styled;
use maui::{App, AsyncApp, IntoElement, Window};
use maui_plugin::Services;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use url::Url;

static NEXT: AtomicU32 = AtomicU32::new(1);
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    /// Forward dialogs and permission requests as events for explicit decisions.
    pub intercept_dialogs: bool,
    pub request_permissions: bool,
    pub intercept_files: bool,
    /// Serve packaged resources without an HTTP server.
    pub resources: BTreeMap<String, Resource>,
    /// Request non-static resources through the event stream on these app-* schemes.
    pub custom_schemes: BTreeSet<String>,
    /// Exact origins for HTTP interception in Android WebView.
    pub intercept_origins: BTreeSet<String>,
    pub blocked_prefixes: BTreeSet<String>,
    pub javascript: bool,
    pub incognito: bool,
    pub user_agent: Option<String>,
    pub media_requires_gesture: bool,
    pub enable_zoom: bool,
    pub background: [u8; 4],
    pub allow_popups: bool,
    /// Empty allows normal web navigation. Restriction applies to main documents.
    pub navigation_origins: BTreeSet<String>,
    /// Named message channels are opt-in. Only these origins receive the page bridge.
    pub message_origins: BTreeSet<String>,
    pub channels: BTreeSet<String>,
    pub scripts: Vec<Script>,
    pub console: bool,
    /// Settings for the Web target. The browser still enforces its permissions policy.
    pub iframe: IframeOptions,
    /// Enable developer tools in WebView2 and WebKitGTK.
    pub devtools: bool,
    /// Enable built-in WebView2 keyboard shortcuts.
    pub browser_shortcuts: bool,
    /// Opt into saving downloads under an existing absolute directory on supported engines.
    pub download_directory: Option<std::path::PathBuf>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            intercept_dialogs: false,
            intercept_files: false,
            request_permissions: false,
            blocked_prefixes: Default::default(),
            resources: Default::default(),
            custom_schemes: Default::default(),
            intercept_origins: Default::default(),
            javascript: true,
            incognito: false,
            user_agent: None,
            media_requires_gesture: true,
            enable_zoom: true,
            background: [255; 4],
            allow_popups: false,
            navigation_origins: Default::default(),
            message_origins: Default::default(),
            channels: Default::default(),
            scripts: vec![],
            console: false,
            iframe: IframeOptions::default(),
            devtools: false,
            browser_shortcuts: true,
            download_directory: None,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IframeOptions {
    pub title: Option<String>,
    pub allow: Option<String>,
    pub referrer_policy: Option<String>,
    pub allow_fullscreen: bool,
    pub allow_downloads: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    pub source: String,
    pub at_start: bool,
    /// A named WKContentWorld. None selects the page's own JavaScript environment.
    pub world: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    /// Supplying bytes selects POST. An absent body selects GET.
    pub body: Option<Vec<u8>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub kind: String,
    #[serde(default)]
    pub data: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub current: i32,
    pub entries: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default, rename = "httpOnly")]
    pub http_only: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub offscreen: bool,
    pub history: bool,
    pub post: bool,
    pub cookies: bool,
    pub incognito: bool,
    pub start_scripts: bool,
    pub replace_scripts: bool,
    pub isolated_worlds: bool,
    pub managed_downloads: bool,
    pub native: bool,
    pub screenshot: bool,
    pub pdf: bool,
    pub archive: Option<ArchiveFormat>,
    pub navigation_state: bool,
    pub clear_history: bool,
    pub print: bool,
    pub native_dialogs: bool,
    pub permission_requests: bool,
    pub file_selection: bool,
    pub custom_resources: bool,
    pub content_filter: bool,
    pub http_interception: bool,
}
impl Capabilities {
    pub fn current() -> Self {
        let apple = cfg!(any(target_os = "macos", target_os = "ios"));
        let android = cfg!(target_os = "android");
        let desktop = cfg!(any(
            windows,
            target_os = "freebsd",
            all(target_os = "linux", not(target_env = "ohos"))
        ));
        let native = apple || android || desktop || cfg!(target_env = "ohos");
        Self {
            screenshot: native,
            pdf: apple || android || cfg!(target_env = "ohos") || cfg!(windows),
            archive: if apple {
                Some(ArchiveFormat::WebArchive)
            } else if native {
                Some(ArchiveFormat::Mhtml)
            } else {
                None
            },
            navigation_state: native && !cfg!(windows),
            clear_history: android || cfg!(target_env = "ohos") || cfg!(windows),
            print: native || cfg!(all(target_arch = "wasm32", target_os = "unknown")),
            native_dialogs: apple || android || cfg!(target_env = "ohos"),
            permission_requests: apple || android || cfg!(target_env = "ohos"),
            file_selection: android || cfg!(any(target_env = "ohos", target_os = "macos")),
            custom_resources: apple || android || desktop || cfg!(target_env = "ohos"),
            http_interception: android,
            content_filter: native,
            offscreen: native,
            history: native,
            post: apple || android || cfg!(target_env = "ohos"),
            cookies: native,
            incognito: apple || desktop,
            start_scripts: apple || desktop || android || cfg!(target_env = "ohos"),
            replace_scripts: apple
                || android
                || cfg!(all(target_arch = "wasm32", target_os = "unknown")),
            isolated_worlds: apple,
            managed_downloads: apple || desktop,
            native,
        }
    }
}

impl Options {
    fn validate(&self) -> Result<()> {
        self.validate_browser()?;
        ensure!(
            !self.incognito || Capabilities::current().incognito,
            "Private sessions unavailable"
        );
        for origin in self
            .navigation_origins
            .iter()
            .chain(&self.message_origins)
            .chain(&self.intercept_origins)
        {
            let url = Url::parse(origin)?;
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.origin().ascii_serialization() == *origin,
                "Expected an exact http(s) origin"
            );
        }
        for channel in &self.channels {
            validate_channel(channel)?
        }
        ensure!(
            (self.channels.is_empty() && !self.console) || !self.message_origins.is_empty(),
            "Message channels and console forwarding require an explicit trusted origin"
        );
        ensure!(
            self.javascript
                || (self.channels.is_empty() && !self.console && self.scripts.is_empty()),
            "Page scripts and message channels require JavaScript"
        );
        for script in &self.scripts {
            ensure!(!script.source.trim().is_empty(), "Empty user script");
            if let Some(world) = &script.world {
                validate_world(world)?;
            }
        }
        if let Some(dir) = &self.download_directory {
            ensure!(
                Capabilities::current().managed_downloads,
                "Managed downloads unavailable"
            );
            ensure!(
                dir.is_absolute() && dir.is_dir(),
                "Expected an existing absolute download directory"
            );
        }
        Ok(())
    }

    fn accepts(&self, event: &Event, channels: &BTreeSet<String>) -> bool {
        match event.kind.as_str() {
            "message" => event.data["name"]
                .as_str()
                .is_some_and(|name| channels.contains(name)),
            "console" => self.console,
            _ => true,
        }
    }
    fn args(&self, id: u32) -> Result<Value> {
        self.validate()?;
        let mut v = serde_json::to_value(self)?;
        v["id"] = id.into();
        v["op"] = "create".into();
        let mut start = String::new();
        if self.javascript && !self.message_origins.is_empty() {
            let install = include_str!("channel.js");
            if cfg!(target_arch = "wasm32") {
                v["bridge"] = install.into();
            } else {
                start = format!(
                    r#"(()=>{{if(self!==top||!{}.includes(window.origin))return;
const send=(kind,data)=>{{const value=JSON.stringify({{kind,data}});if(window.webkit?.messageHandlers?.maui)window.webkit.messageHandlers.maui.postMessage(value);else if(window.mauiNative)window.mauiNative.postMessage(value);else if(window.ipc)window.ipc.postMessage(value)}};
({install})({},{},send);
}})();"#,
                    json!(self.message_origins),
                    json!(self.channels),
                    self.console
                );
            }
        }
        let mut end = String::new();
        if self.javascript {
            for s in &self.scripts {
                if s.world.is_some() {
                    continue;
                }
                let dest = if s.at_start { &mut start } else { &mut end };
                dest.push_str(&s.source);
                dest.push_str("\n;\n");
            }
        }
        v["start"] = start.into();
        v["end"] = end.into();
        Ok(v)
    }
}
fn validate_world(world: &str) -> Result<()> {
    ensure!(
        Capabilities::current().isolated_worlds,
        "Isolated JavaScript worlds unavailable"
    );
    ensure!(
        !world.trim().is_empty() && !world.contains('\0'),
        "Invalid JavaScript world"
    );
    Ok(())
}
fn validate_channel(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && name
                .bytes()
                .enumerate()
                .all(|(i, b)| b.is_ascii_alphabetic()
                    || b == b'_'
                    || (i > 0 && b.is_ascii_digit()))
            && !matches!(
                name,
                "__mauiPage"
                    | "__mauiChannels"
                    | "__proto__"
                    | "constructor"
                    | "prototype"
                    | "webkit"
                    | "ipc"
                    | "mauiNative"
            ),
        "Invalid channel name"
    );
    Ok(())
}
fn validate_url(s: &str, options: &Options) -> Result<Url> {
    let url = Url::parse(s)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "Expected an http(s) URL without credentials"
    );
    ensure!(
        options.navigation_origins.is_empty()
            || options
                .navigation_origins
                .contains(&url.origin().ascii_serialization()),
        "Navigation blocked"
    );
    Ok(url)
}
pub struct WebView {
    host: bridge::Bridge,
}
pub fn register(s: &mut Services) -> Result<(), &'static str> {
    let host = bridge::Bridge::new(s)?;
    s.register(Rc::new(WebView { host }))
        .map_err(|_| "duplicate WebView")
}
#[derive(Clone)]
pub struct Controller(Rc<Session>);
struct Session {
    events: maui_plugin::host::EventReader,
    host: bridge::Bridge,
    id: u32,
    app: AsyncApp,
    options: Options,
    javascript: Cell<bool>,
    channels: std::cell::RefCell<BTreeSet<String>>,
    scripts: std::cell::RefCell<Vec<Script>>,
    changes: async_lock::Mutex<()>,
    lifetime: Lifetime,
    // The release guard owns the attachment. A retained controller must not
    // keep WKWebView in the window after close or plugin shutdown.
    #[cfg(target_os = "macos")]
    view: std::rc::Weak<std::cell::OnceCell<maui::NativeView>>,
    #[cfg(not(target_os = "macos"))]
    overlay: std::cell::OnceCell<maui::NativeOverlay>,
}
// Creation and destruction share one lock. If a future is dropped after
// dispatch, the native operation may already have succeeded. The same id is
// reused for a retry, and the release guard stays armed until confirmation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    New,
    Opening,
    Ready,
    Closing,
}
struct Lifetime {
    phase: async_lock::Mutex<Phase>,
    release: maui_plugin::host::Release,
}
impl Lifetime {
    async fn ready(&self, create: impl Future<Output = Result<()>>) -> Result<()> {
        let mut phase = self.phase.lock().await;
        ensure!(
            self.release.is_armed() && *phase != Phase::Closing,
            "WebView closed"
        );
        if *phase != Phase::Ready {
            *phase = Phase::Opening;
            create.await?;
            *phase = Phase::Ready;
        }
        Ok(())
    }
    async fn close(&self, close: impl Future<Output = Result<()>>) -> Result<()> {
        let mut phase = self.phase.lock().await;
        if !self.release.is_armed() {
            return Ok(());
        }
        if *phase != Phase::New {
            *phase = Phase::Closing;
            close.await?;
        }
        self.release.disarm();
        Ok(())
    }
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        if *self.phase.get_mut() == Phase::New {
            self.release.disarm();
        }
    }
}

impl WebView {
    /// Clears the engine's shared website data without keeping a controller in the view.
    pub fn clear_data(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<impl Future<Output = Result<()>> + use<>> {
        ensure!(
            Capabilities::current().native,
            "Website data is managed by the browser"
        );
        let session = self.create(Options::default(), window, cx)?;
        Ok(async move {
            let result = session.clear_data().await;
            let closed = session.close().await;
            result.and(closed)
        })
    }

    pub fn create(
        &self,
        options: Options,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<Controller> {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        options.validate()?;
        #[cfg(target_os = "macos")]
        let view = Rc::new(std::cell::OnceCell::new());
        let release = self.host.release_session(
            id,
            cx.to_async(),
            #[cfg(target_os = "macos")]
            view.clone(),
        )?;
        #[cfg(target_os = "macos")]
        {
            unsafe extern "C" {
                fn maui_webview_create(args: *const std::ffi::c_char) -> *mut std::ffi::c_void;
            }
            let args = std::ffi::CString::new(options.args(id)?.to_string())?;
            // SAFETY: Swift stores the WKWebView in its session table until close.
            // The newly created, unattached view is retained by MAUI during attachment.
            let ptr = std::ptr::NonNull::new(unsafe { maui_webview_create(args.as_ptr()) })
                .context("Unable to create WKWebView")?;
            let attachment = unsafe { maui::NativeView::new(ptr, _window, cx) }?;
            view.get_or_init(|| attachment);
        }
        #[cfg(any(
            windows,
            target_os = "freebsd",
            all(target_os = "linux", not(target_env = "ohos"))
        ))]
        desktop::create(id, &options, _window, cx)?;
        Ok(Controller(Rc::new(Session {
            events: Default::default(),
            id,
            host: self.host.clone(),
            app: cx.to_async(),
            javascript: Cell::new(options.javascript),
            channels: std::cell::RefCell::new(options.channels.clone()),
            scripts: std::cell::RefCell::new(options.scripts.clone()),
            changes: async_lock::Mutex::new(()),
            options,
            lifetime: Lifetime {
                release,
                phase: async_lock::Mutex::new(
                    if cfg!(any(
                        target_os = "macos",
                        windows,
                        target_os = "freebsd",
                        all(target_os = "linux", not(target_env = "ohos"))
                    )) {
                        Phase::Ready
                    } else {
                        Phase::New
                    },
                ),
            },
            #[cfg(target_os = "macos")]
            view: Rc::downgrade(&view),
            #[cfg(not(target_os = "macos"))]
            overlay: Default::default(),
        })))
    }
}
impl Controller {
    pub fn element(&self) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        {
            self.0
                .view
                .upgrade()
                .and_then(|view| view.get().cloned())
                .map_or_else(|| maui::div().size_full(), IntoElement::into_element)
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.0
                .overlay
                .get_or_init(|| {
                    let weak = Rc::downgrade(&self.0);
                    maui::NativeOverlay::new(move |placement| {
                        let weak = weak.clone();
                        async move {
                            let Some(session) = weak.upgrade() else {
                                return;
                            };
                            if !session.lifetime.release.is_armed() {
                                return;
                            }
                            let args = match placement {
                                Some(p) => json!({
                                    "rect": p.frame(),
                                    "clip": p.local_clip(),
                                    "layer": p.layer,
                                    "focused": p.focused,
                                }),
                                None => json!({"rect": [0, 0, 0, 0, 1]}),
                            };
                            let _ = Controller(session).unit("place", args).await;
                        }
                    })
                })
                .clone()
        }
    }
    async fn ready(&self) -> Result<()> {
        self.0
            .lifetime
            .ready(async {
                self.0.host.call(self.0.options.args(self.0.id)?).await?;
                Ok(())
            })
            .await
    }
    async fn command(&self, op: &str, mut args: Value) -> Result<Value> {
        self.ready().await?;
        args["op"] = op.into();
        args["id"] = self.0.id.into();
        self.0
            .host
            .call(args)
            .await
            .with_context(|| format!("WebView {op} failed"))
    }
    async fn unit(&self, op: &str, args: Value) -> Result<()> {
        self.command(op, args).await?;
        Ok(())
    }
    /// True after close, plugin shutdown or loss of the owning native host.
    pub fn is_closed(&self) -> bool {
        !self.0.lifetime.release.is_armed()
    }
    pub async fn close(&self) -> Result<()> {
        self.0
            .lifetime
            .close(async {
                self.0
                    .host
                    .call(json!({"id":self.0.id,"op":"close"}))
                    .await?;
                Ok(())
            })
            .await
    }
    pub async fn hide(&self) -> Result<()> {
        #[cfg(not(target_os = "macos"))]
        {
            if let Some(overlay) = self.0.overlay.get() {
                overlay.hide();
                return Ok(());
            }
            self.unit("place", json!({"rect":[0,0,0,0,1]})).await?
        }
        Ok(())
    }
    pub async fn load(&self, url: &str) -> Result<()> {
        self.load_request(&Request {
            url: url.into(),
            ..Default::default()
        })
        .await
    }
    pub async fn load_request(&self, r: &Request) -> Result<()> {
        if !self.0.options.permits_resource(&r.url) {
            validate_url(&r.url, &self.0.options)?;
        }
        for (name, value) in &r.headers {
            ensure!(
                !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !value.contains(['\r', '\n', '\0']),
                "Invalid header"
            );
        }
        ensure!(
            r.body.is_none() || Capabilities::current().post,
            "POST is unavailable on this engine"
        );
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        if let Some(bytes) = &r.body {
            self.ready().await?;
            self.0
                .host
                .transfer(
                    json!({"op":"load","id":self.0.id,"url":r.url,"headers":r.headers}),
                    bytes,
                )
                .await?;
            return Ok(());
        }
        self.unit("load", serde_json::to_value(r)?).await
    }
    pub async fn html(&self, html: &str, base: Option<&str>) -> Result<()> {
        if let Some(url) = base {
            validate_url(url, &self.0.options)?;
        }
        self.unit("html", json!({"html":html,"base":base})).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn file(&self, path: &std::path::Path) -> Result<()> {
        ensure!(path.is_absolute(), "Expected an absolute file path");
        let data = std::fs::read_to_string(path)?;
        self.html(&data, None).await
    }
    pub async fn asset(&self, bytes: &[u8]) -> Result<()> {
        self.html(std::str::from_utf8(bytes)?, None).await
    }
    pub async fn back(&self) -> Result<()> {
        self.unit("back", json!({})).await
    }
    pub async fn forward(&self) -> Result<()> {
        self.unit("forward", json!({})).await
    }
    pub async fn reload(&self) -> Result<()> {
        self.unit("reload", json!({})).await
    }
    pub async fn stop(&self) -> Result<()> {
        self.unit("stop", json!({})).await
    }
    pub async fn history(&self) -> Result<History> {
        Ok(serde_json::from_value(
            self.command("history", json!({})).await?,
        )?)
    }
    pub async fn go_to(&self, index: u32) -> Result<()> {
        self.unit("go", json!({"index":index})).await
    }
    pub async fn can_go_back(&self) -> Result<bool> {
        if !Capabilities::current().history {
            return self.can_navigate("canGoBack").await;
        }
        Ok(self.history().await?.current > 0)
    }
    pub async fn can_go_forward(&self) -> Result<bool> {
        if !Capabilities::current().history {
            return self.can_navigate("canGoForward").await;
        }
        let h = self.history().await?;
        Ok(h.current + 1 < h.entries.len() as i32)
    }
    pub async fn url(&self) -> Result<Option<String>> {
        Ok(serde_json::from_value(
            self.command("url", json!({})).await?,
        )?)
    }
    pub async fn title(&self) -> Result<Option<String>> {
        Ok(serde_json::from_value(
            self.command("title", json!({})).await?,
        )?)
    }
    pub async fn next_event(&self) -> Result<Event> {
        loop {
            self.ready().await?;
            let event = serde_json::from_value(
                self.0
                    .events
                    .next(|| {
                        let host = self.0.host.clone();
                        let id = self.0.id;
                        Box::pin(async move { host.call(json!({"op":"event","id":id})).await })
                    })
                    .await?,
            )?;
            if self.0.options.accepts(&event, &self.0.channels.borrow()) {
                return Ok(event);
            }
        }
    }
    /// Replace scripts for subsequent documents. Pass an empty vector to remove them.
    pub async fn replace_scripts(&self, scripts: Vec<Script>) -> Result<()> {
        ensure!(
            Capabilities::current().replace_scripts,
            "Cannot replace scripts on this engine"
        );
        let _lock = self.0.changes.lock().await;
        let channels = self.0.channels.borrow().clone();
        self.update_scripts(&scripts, channels).await?;
        *self.0.scripts.borrow_mut() = scripts;
        Ok(())
    }
    pub async fn evaluate_in(&self, world: &str, source: &str) -> Result<Value> {
        ensure!(self.0.javascript.get(), "JavaScript disabled");
        validate_world(world)?;
        self.command("eval", json!({"source":source, "world":world}))
            .await
    }
    pub async fn evaluate(&self, source: &str) -> Result<Value> {
        ensure!(self.0.javascript.get(), "JavaScript disabled");
        self.command("eval", json!({"source":source})).await
    }
    pub async fn call_async(&self, body: &str, args: Value, timeout: Duration) -> Result<Value> {
        let key = json!(format!(
            "__maui_result_{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let js = format!(
            "(()=>{{const slot={{}};window[{key}]=slot;(async(args)=>{{{body}\n}})({args}).then(value=>slot.result={{value}},e=>slot.result={{error:String(e)}});return true}})()"
        );
        self.evaluate(&js).await?;
        let start = web_time::Instant::now();
        loop {
            let result = self
                .evaluate(&format!(
                    "(()=>{{let r=window[{key}]?.result;if(r)delete window[{key}];return r||null}})()"
                ))
                .await?;
            if let Some(err) = result["error"].as_str() {
                anyhow::bail!("{err}")
            }
            if !result.is_null() {
                return Ok(result["value"].clone());
            }
            if start.elapsed() >= timeout {
                let _ = self.evaluate(&format!("delete window[{key}]")).await;
                anyhow::bail!("JavaScript timed out")
            }
            self.0
                .app
                .background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
    }
    pub async fn scroll_to(&self, x: i32, y: i32) -> Result<()> {
        self.evaluate(&format!("window.scrollTo({x},{y})")).await?;
        Ok(())
    }
    pub async fn scroll_by(&self, x: i32, y: i32) -> Result<()> {
        self.evaluate(&format!("window.scrollBy({x},{y})")).await?;
        Ok(())
    }
    pub async fn scroll_position(&self) -> Result<[f64; 2]> {
        Ok(serde_json::from_value(
            self.evaluate("[window.scrollX,window.scrollY]").await?,
        )?)
    }
    pub async fn find(
        &self,
        s: &str,
        forward: bool,
        case_sensitive: bool,
        wrap: bool,
    ) -> Result<bool> {
        let value = self
            .evaluate(&format!(
                "window.find({},{case_sensitive},{},{wrap})",
                json!(s),
                !forward
            ))
            .await?;
        value.as_bool().context("Find unavailable")
    }
    pub async fn clear_find(&self) -> Result<()> {
        self.evaluate("window.getSelection().removeAllRanges()")
            .await?;
        Ok(())
    }
    pub async fn zoom(&self, factor: f64) -> Result<()> {
        ensure!((0.25..=5.).contains(&factor), "Invalid zoom");
        self.unit("zoom", json!({"factor":factor})).await
    }
    pub async fn user_agent(&self) -> Result<String> {
        Ok(serde_json::from_value(
            self.evaluate("navigator.userAgent").await?,
        )?)
    }
    pub async fn clear_storage(&self) -> Result<()> {
        self.evaluate("window.localStorage.clear()").await?;
        Ok(())
    }
    pub async fn clear_cache(&self) -> Result<()> {
        self.unit("clearCache", json!({})).await
    }
    pub async fn clear_data(&self) -> Result<()> {
        self.unit("clearData", json!({})).await
    }
    pub async fn cookies(&self, url: &str) -> Result<Vec<Cookie>> {
        validate_url(url, &self.0.options)?;
        Ok(serde_json::from_value(
            self.command("cookies", json!({"url":url})).await?,
        )?)
    }
    pub async fn set_cookie(&self, cookie: &Cookie) -> Result<()> {
        self.cookie("setCookie", cookie).await
    }
    pub async fn delete_cookie(&self, cookie: &Cookie) -> Result<()> {
        self.cookie("deleteCookie", cookie).await
    }
    async fn cookie(&self, op: &str, cookie: &Cookie) -> Result<()> {
        ensure!(
            !cookie.name.is_empty()
                && !cookie.name.contains(['=', ';', ' ', '\r', '\n'])
                && !cookie.value.contains([';', '\r', '\n'])
                && cookie.path.starts_with('/')
                && !cookie.path.contains([';', '\r', '\n']),
            "Invalid cookie"
        );
        let url = format!("https://{}", cookie.domain.trim_start_matches('.'));
        let parsed = validate_url(&url, &self.0.options)?;
        ensure!(
            parsed.host_str() == Some(cookie.domain.trim_start_matches('.')),
            "Invalid cookie domain"
        );
        self.unit(op, json!({"url":url,"cookie":cookie})).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn lifetime() -> (Services, Lifetime, Rc<Cell<u32>>) {
        let host = Rc::new(maui_plugin::host::testing::MockHost::default());
        let services = host.services();
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        let release = services
            .bind_adapter(None)
            .unwrap()
            .release_on_drop("close", vec![], move |_| observed.set(observed.get() + 1))
            .unwrap();
        let lifetime = Lifetime {
            phase: async_lock::Mutex::new(Phase::New),
            release,
        };
        (services, lifetime, count)
    }

    #[test]
    fn cancelled_or_failed_close_can_be_retried_without_reopening() {
        let (_services, life, released) = lifetime();
        futures_lite::future::block_on(async {
            life.ready(async { Ok(()) }).await.unwrap();
            let mut interrupted = Box::pin(life.close(std::future::pending()));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(interrupted.as_mut().poll(&mut cx).is_pending());
            drop(interrupted);
            assert!(
                life.ready(async { panic!("must not reopen") })
                    .await
                    .is_err()
            );
            assert!(
                life.close(async { anyhow::bail!("host failed") })
                    .await
                    .is_err()
            );
            // Like the macOS attachment, the release callback owns a handle
            // until close is confirmed, even if the controller outlives it.
            assert_eq!(Rc::strong_count(&released), 2);
            life.close(async { Ok(()) }).await.unwrap();
            assert_eq!(Rc::strong_count(&released), 1);
            life.close(async { panic!("duplicate close") })
                .await
                .unwrap();
            drop(life);
            assert_eq!(released.get(), 0);
        });
    }

    #[test]
    fn interrupted_creation_is_released_on_detach_and_unused_sessions_are_free() {
        let (mut services, life, released) = lifetime();
        let mut opening = Box::pin(life.ready(std::future::pending()));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(opening.as_mut().poll(&mut cx).is_pending());
        drop(opening);
        services.shutdown();
        assert_eq!(released.get(), 1);
        assert_eq!(Rc::strong_count(&released), 1);
        drop(life);
        assert_eq!(released.get(), 1);
        let (_services, unused, released) = lifetime();
        drop(unused);
        assert_eq!(released.get(), 0);
    }

    #[test]
    fn custom_schemes_are_scoped_to_registered_assets_and_hosts() {
        let mut options = Options::default();
        let url = "app-docs://local/index.html";
        options.resources.insert(
            url.into(),
            Resource::new("text/html", b"<title>Offline</title>"),
        );
        assert!(options.permits_resource(url));
        assert!(!options.permits_resource("app-docs://local/other"));
        options.custom_schemes.insert("app-docs".into());
        assert!(options.permits_resource("app-docs://local/other"));
        assert_eq!(
            options.validate().is_ok(),
            Capabilities::current().custom_resources
        );
        for other in [
            "app-docs://localhost/file",
            "app-docs://user@local/file",
            "app-docs://local:8080/file",
            "file:///file",
        ] {
            assert!(!options.permits_resource(other));
        }
        options.custom_schemes.insert("https".into());
        assert!(options.validate().is_err());
    }
    #[test]
    fn page_permissions_require_explicit_origins() {
        let mut options = Options {
            request_permissions: true,
            ..Default::default()
        };
        assert!(options.validate().is_err());
        options.message_origins.insert("https://maui.rs".into());
        assert_eq!(
            options.validate().is_ok(),
            Capabilities::current().permission_requests
        );
        options.blocked_prefixes.insert("https://*/".into());
        assert!(options.validate().is_err());
    }
    #[test]
    fn resource_events_are_distinct_from_page_messages() {
        let mut event = Event {
            kind: "resource".into(),
            data: json!({"method":"POST","token":"a","url":"app-x://local/","body":"YWJj"}),
        };
        let request = ResourceRequest::from_event(&event).unwrap();
        assert_eq!(request.bytes().unwrap().unwrap(), b"abc");
        event.kind = "message".into();
        assert!(ResourceRequest::from_event(&event).is_err());
    }
    #[test]
    fn exact_origins_only() {
        let mut opts = Options::default();
        opts.navigation_origins.insert("https://maui.rs".into());
        assert!(validate_url("https://maui.rs/path", &opts).is_ok());
        for url in [
            "https://maui.rs.other",
            "http://maui.rs",
            "javascript:alert(1)",
            "https://me@maui.rs",
        ] {
            assert!(validate_url(url, &opts).is_err())
        }
    }
    #[test]
    fn isolated_channels() {
        let mut opts = Options::default();
        opts.channels.insert("Messages".into());
        assert!(opts.validate().is_err());
        opts.message_origins.insert("https://maui.rs".into());
        assert!(
            opts.args(1).unwrap()["start"]
                .as_str()
                .unwrap()
                .contains("Messages")
        );
        opts.channels.insert("__proto__".into());
        assert!(opts.validate().is_err())
    }
    #[test]
    fn only_configured_messages_are_forwarded() {
        let mut opts = Options::default();
        let event = Event {
            kind: "message".into(),
            data: json!({"name":"Inbox"}),
        };
        assert!(!opts.accepts(&event, &opts.channels));
        opts.channels.insert("Inbox".into());
        assert!(opts.accepts(&event, &opts.channels));
        assert!(!opts.accepts(
            &Event {
                kind: "console".into(),
                data: Value::Null
            },
            &opts.channels
        ));
        opts.javascript = false;
        opts.message_origins.insert("https://maui.rs".into());
        assert!(opts.validate().is_err());
    }
    #[test]
    fn script_worlds_never_fall_back_to_the_page() {
        let mut opts = Options::default();
        opts.scripts.push(Script {
            source: "window.hidden=1".into(),
            world: Some("private".into()),
            ..Default::default()
        });
        if Capabilities::current().isolated_worlds {
            let args = opts.args(1).unwrap();
            assert_eq!(args["end"], "");
            assert_eq!(args["scripts"][0]["world"], "private");
        } else {
            assert!(opts.args(1).is_err());
        }
        opts.scripts[0].world = Some("".into());
        assert!(opts.args(1).is_err());
    }
}
