//! Browser features are negotiated per engine. Native state stays on the UI thread.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ArchiveFormat {
    WebArchive,
    Mhtml,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resource {
    pub mime: String,
    pub body: String,
}
impl Resource {
    pub fn new(mime: impl Into<String>, bytes: impl AsRef<[u8]>) -> Self {
        Self {
            mime: mime.into(),
            body: STANDARD.encode(bytes),
        }
    }
}

/// A snapshot is scoped to its browser and released automatically.
pub struct NavigationState {
    owner: std::rc::Weak<Session>,
    token: u32,
}
impl Drop for NavigationState {
    fn drop(&mut self) {
        let Some(session) = self.owner.upgrade() else {
            return;
        };
        if !session.lifetime.release.is_armed() {
            return;
        }
        let token = self.token;
        let id = session.id;
        let host = session.host.clone();
        session
            .app
            .spawn(async move |_| {
                let _ = host
                    .call(json!({"op":"forgetState","id":id,"token":token}))
                    .await;
            })
            .detach();
    }
}

#[derive(Debug)]
pub enum Decision {
    Cancel,
    Accept,
    Prompt(String),
    SelectFiles(Vec<String>),
    AllowCapture,
}

fn valid_scheme(name: &str) -> bool {
    name.starts_with("app-")
        && (5..=48).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResourceRequest {
    token: String,
    pub url: String,
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
}
impl ResourceRequest {
    pub fn from_event(event: &Event) -> Result<Self> {
        ensure!(event.kind == "resource", "Expected a resource event");
        Ok(serde_json::from_value(event.data.clone())?)
    }
    pub fn bytes(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .body
            .as_ref()
            .map(|data| STANDARD.decode(data))
            .transpose()?)
    }
}
impl Options {
    pub(super) fn permits_resource(&self, url: &str) -> bool {
        self.resources.contains_key(url)
            || Url::parse(url).is_ok_and(|u| {
                self.custom_schemes.contains(u.scheme())
                    && u.host_str() == Some("local")
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.port().is_none()
            })
    }
    pub(super) fn validate_browser(&self) -> Result<()> {
        let caps = Capabilities::current();
        ensure!(
            !self.intercept_dialogs || caps.native_dialogs,
            "Cannot intercept native dialogs"
        );
        ensure!(
            !self.request_permissions
                || (caps.permission_requests && !self.message_origins.is_empty()),
            "Capture requires trusted origins and a supported engine"
        );
        ensure!(
            !self.intercept_files || caps.file_selection,
            "Cannot override file selection"
        );
        ensure!(
            (self.resources.is_empty() && self.custom_schemes.is_empty()) || caps.custom_resources,
            "Custom resources unavailable"
        );
        ensure!(
            self.blocked_prefixes.is_empty() || caps.content_filter,
            "Content filters unavailable"
        );
        ensure!(
            self.intercept_origins.is_empty() || caps.http_interception,
            "HTTP interception unavailable"
        );
        for name in &self.custom_schemes {
            ensure!(valid_scheme(name), "Invalid app scheme");
        }
        for prefix in &self.blocked_prefixes {
            let url = Url::parse(prefix)?;
            ensure!(
                matches!(url.scheme(), "https" | "http")
                    && url.host_str().is_some()
                    && prefix.is_ascii()
                    && !prefix.contains('*')
                    && !prefix.contains(['\n', '\r', '\0']),
                "Invalid content filter"
            );
        }
        for (key, resource) in &self.resources {
            let url = Url::parse(key)?;
            ensure!(
                valid_scheme(url.scheme())
                    && url.host_str() == Some("local")
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.port().is_none()
                    && url.fragment().is_none()
                    && url.as_str() == key,
                "Expected app-<scheme>://local/path"
            );
            ensure!(
                resource.mime.contains('/')
                    && resource
                        .mime
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/+.-".contains(&c)),
                "Invalid resource MIME type"
            );
            STANDARD.decode(&resource.body)?;
        }
        Ok(())
    }
}

impl Controller {
    /// Resolve a resource event. Pass None to decline the request.
    pub async fn respond(
        &self,
        request: &ResourceRequest,
        response: Option<&Resource>,
    ) -> Result<()> {
        if let Some(data) = response {
            ensure!(
                data.mime.contains('/')
                    && data
                        .mime
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/+.-".contains(&c)),
                "Invalid MIME type"
            );
            STANDARD.decode(&data.body)?;
        }
        self.unit("resource", json!({"token":request.token,"value":response}))
            .await
    }
    /// Changes page script execution. Some engines apply the setting on the next navigation.
    pub async fn set_javascript(&self, enabled: bool) -> Result<()> {
        let _lock = self.0.changes.lock().await;
        if enabled == self.0.javascript.get() {
            return Ok(());
        }
        self.unit("javascript", json!({"enabled":enabled})).await?;
        self.0.javascript.set(enabled);
        Ok(())
    }
    pub async fn allow_popups(&self, enabled: bool) -> Result<()> {
        self.unit("popups", json!({"enabled":enabled})).await
    }
    pub(super) async fn can_navigate(&self, op: &str) -> Result<bool> {
        self.command(op, json!({}))
            .await?
            .as_bool()
            .context("Navigation query unavailable")
    }
    pub(super) async fn update_scripts(
        &self,
        scripts: &[Script],
        channels: BTreeSet<String>,
    ) -> Result<()> {
        let args = Options {
            scripts: scripts.into(),
            channels,
            ..self.0.options.clone()
        }
        .args(self.0.id)?;
        self.unit("scripts", args).await
    }
    /// Register or remove a trusted channel on this page and subsequent pages.
    pub async fn set_channel(&self, name: &str, enabled: bool) -> Result<()> {
        validate_channel(name)?;
        ensure!(
            Capabilities::current().replace_scripts
                && !self.0.options.message_origins.is_empty()
                && self.0.javascript.get(),
            "Runtime channels unavailable"
        );
        let _lock = self.0.changes.lock().await;
        let mut channels = self.0.channels.borrow().clone();
        if enabled {
            channels.insert(name.into());
        } else {
            channels.remove(name);
        }
        let scripts = self.0.scripts.borrow().clone();
        self.update_scripts(&scripts, channels.clone()).await?;
        *self.0.channels.borrow_mut() = channels;
        let source = format!(
            "!window.__mauiChannels || window.__mauiChannels.configure({},{enabled})",
            json!(name)
        );
        ensure!(
            self.evaluate(&source).await? == true,
            "Channel name conflicts with a page property"
        );
        Ok(())
    }
    /// Complete a JavaScript channel.call(value) Promise exactly once.
    pub async fn reply(&self, event: &Event, result: Result<Value, String>) -> Result<()> {
        ensure!(
            event.kind == "message" && self.0.options.accepts(event, &self.0.channels.borrow()),
            "Unexpected channel"
        );
        let key = event.data["request"].as_str().context("One-way message")?;
        let ok = result.is_ok();
        let value = result.unwrap_or_else(Value::String);
        let js = format!(
            "window.__mauiChannels?.settle({},{ok},{value}) ?? false",
            json!(key)
        );
        ensure!(
            self.evaluate(&js).await? == true,
            "Request expired or already answered"
        );
        Ok(())
    }
    /// Resolve a native dialog, file selection, or capture request. Unanswered requests expire.
    pub async fn answer(&self, event: &Event, decision: Decision) -> Result<()> {
        let token = event.data["token"]
            .as_str()
            .context("Missing decision token")?;
        let value = match (event.kind.as_str(), decision) {
            ("dialog" | "permission" | "fileChooser", Decision::Cancel) => Value::Null,
            ("dialog", Decision::Accept) => Value::Bool(true),
            ("dialog", Decision::Prompt(value)) => Value::String(value),
            ("fileChooser", Decision::SelectFiles(paths)) => json!(paths),
            ("permission", Decision::AllowCapture) => Value::Bool(true),
            _ => anyhow::bail!("Decision does not match event"),
        };
        self.unit("answer", json!({"token":token,"value":value}))
            .await
    }
    pub async fn save_navigation_state(&self) -> Result<NavigationState> {
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        self.unit("saveState", json!({"token":token})).await?;
        Ok(NavigationState {
            owner: Rc::downgrade(&self.0),
            token,
        })
    }
    pub async fn restore_navigation_state(&self, state: &NavigationState) -> Result<()> {
        ensure!(
            state.owner.ptr_eq(&Rc::downgrade(&self.0)),
            "Snapshot belongs to another view"
        );
        self.unit("restoreState", json!({"token":state.token}))
            .await
    }
    pub async fn clear_history(&self) -> Result<()> {
        self.unit("clearHistory", json!({})).await
    }
    async fn export(&self, op: &str) -> Result<Vec<u8>> {
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        let data = {
            self.ready().await?;
            self.0
                .host
                .transfer(json!({"op":op,"id":self.0.id}), &[])
                .await?
                .1
        };
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        let data = {
            let result = self.command(op, json!({})).await?;
            STANDARD.decode(result.as_str().context("Missing export bytes")?)?
        };
        ensure!(!data.is_empty(), "Empty export");
        Ok(data)
    }
    /// Size a native offscreen session before loading content or capturing a viewport.
    /// Mounted views use the size assigned by MAUI layout.
    pub async fn set_viewport(&self, width: u32, height: u32) -> Result<()> {
        ensure!(
            Capabilities::current().offscreen,
            "Offscreen rendering unavailable"
        );
        ensure!(
            width > 0
                && height > 0
                && width <= 16384
                && height <= 16384
                && u64::from(width) * u64::from(height) <= 16777216,
            "Invalid viewport dimensions"
        );
        #[cfg(not(target_os = "macos"))]
        ensure!(
            !self
                .0
                .overlay
                .get()
                .is_some_and(maui::NativeOverlay::is_visible),
            "Use MAUI layout to size a mounted view"
        );
        self.unit("viewport", json!({"width":width,"height":height}))
            .await
    }
    /// Return a PNG of the current viewport.
    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        self.export("screenshot").await
    }
    pub async fn pdf(&self) -> Result<Vec<u8>> {
        self.export("pdf").await
    }
    pub async fn archive(&self) -> Result<Vec<u8>> {
        self.export("archive").await
    }
    pub async fn print(&self, name: &str) -> Result<()> {
        ensure!(
            !name.trim().is_empty() && name.len() <= 256 && !name.contains('\0'),
            "Invalid print job name"
        );
        self.unit("print", json!({"name":name})).await
    }
    async fn page_option(&self, key: &str, value: Value) -> Result<()> {
        self.evaluate(&format!(
            "({})();window.__mauiPage({},{value})",
            include_str!("page.js"),
            json!(key)
        ))
        .await?;
        Ok(())
    }
    pub async fn set_context_menu(&self, enabled: bool) -> Result<()> {
        if cfg!(any(target_os = "android", target_env = "ohos", windows)) {
            self.unit("contextMenu", json!({"enabled":enabled})).await
        } else {
            self.page_option("contextMenu", enabled.into()).await
        }
    }
    pub async fn set_muted(&self, enabled: bool) -> Result<()> {
        if cfg!(any(
            target_os = "android",
            target_env = "ohos",
            windows,
            target_os = "linux",
            target_os = "freebsd"
        )) {
            self.unit("muted", json!({"enabled":enabled})).await
        } else {
            self.page_option("muted", enabled.into()).await
        }
    }
    pub async fn pause_media(&self) -> Result<()> {
        if cfg!(any(
            target_os = "ios",
            target_os = "macos",
            target_env = "ohos"
        )) {
            self.unit("pause", json!({})).await
        } else {
            self.page_option("pause", Value::Null).await
        }
    }
    pub async fn suspend_media(&self, enabled: bool) -> Result<()> {
        if cfg!(any(target_os = "ios", target_os = "macos")) {
            self.unit("suspend", json!({"enabled":enabled})).await
        } else {
            self.page_option("suspended", enabled.into()).await
        }
    }
    pub async fn exit_fullscreen(&self) -> Result<()> {
        if cfg!(any(target_os = "android", target_env = "ohos")) {
            return self.unit("exitFullscreen", json!({})).await;
        }
        self.evaluate("(()=>{if(document.fullscreenElement)document.exitFullscreen();else document.webkitExitFullscreen?.();return true})()").await?;
        Ok(())
    }
    pub async fn set_scrollbars(&self, horizontal: bool, vertical: bool) -> Result<()> {
        if cfg!(any(
            target_os = "android",
            target_os = "ios",
            target_env = "ohos"
        )) {
            self.unit(
                "scrollbars",
                json!({"horizontal":horizontal,"vertical":vertical}),
            )
            .await
        } else {
            self.page_option("scrollbars", json!([horizontal, vertical]))
                .await
        }
    }
    pub async fn set_user_agent(&self, value: Option<&str>) -> Result<()> {
        ensure!(
            value.is_none_or(|v| !v.contains(['\r', '\n', '\0'])),
            "Invalid user agent"
        );
        self.unit("userAgent", json!({"value":value})).await
    }
    pub async fn enable_zoom(&self, enabled: bool) -> Result<()> {
        self.unit("enableZoom", json!({"enabled":enabled})).await
    }
    pub async fn set_background(&self, rgba: [u8; 4]) -> Result<()> {
        self.unit("background", json!({"background":rgba})).await
    }
    pub async fn set_media_requires_gesture(&self, enabled: bool) -> Result<()> {
        self.unit("mediaGesture", json!({"enabled":enabled})).await
    }
    pub async fn set_overscroll(&self, mode: Overscroll) -> Result<()> {
        self.unit("overscroll", json!({"mode":mode as u8})).await
    }
}
#[derive(Debug, Clone, Copy)]
pub enum Overscroll {
    Always,
    IfScrollable,
    Never,
}
