//! WebView2 (Windows) and WebKitGTK (X11). Both engines require UI-thread affinity.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::cell::RefCell;
#[cfg(not(windows))]
mod unix;
#[cfg(windows)]
mod win;
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};
fn send_resource(reply: wry::RequestAsyncResponder, item: Option<(&str, Vec<u8>)>) {
    let builder = wry::http::Response::builder();
    let response = match item {
        Some((mime, bytes)) => builder.header("Content-Type", mime).body(bytes),
        None => builder.status(404).body(Vec::new()),
    };
    reply.respond(response.expect("validated response"))
}
#[cfg(not(windows))]
use unix as native;
#[cfg(windows)]
use win as native;

struct Browser {
    window: maui::AnyWindowHandle,
    layer: Cell<Option<u64>>,
    focused: Cell<bool>,
    filters: async_lock::Mutex<Option<BTreeSet<String>>>,
    pending: Rc<RefCell<BTreeMap<String, wry::RequestAsyncResponder>>>,
    popups: Rc<Cell<bool>>,
    view: wry::WebView,
    #[cfg(not(windows))]
    states: RefCell<BTreeMap<u64, webkit2gtk::WebViewSessionState>>,
    #[cfg(not(windows))]
    transfers: RefCell<Option<unix::Transfers>>,
    events: async_channel::Receiver<Value>,
    title: Rc<RefCell<Option<String>>>,
}
thread_local! {
    static VIEWS: RefCell<BTreeMap<u32, Rc<Browser>>> = const { RefCell::new(BTreeMap::new()) };
}

pub fn create(id: u32, options: &Options, window: &mut Window, _cx: &mut App) -> Result<()> {
    #[cfg(not(windows))]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        ensure!(
            matches!(
                window.window_handle()?.as_raw(),
                RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)
            ),
            "WebKitGTK requires an X11 MAUI window"
        );
        gtk::init().map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let args = options.args(id)?;
    let start = args["start"].as_str().unwrap();
    let end = args["end"].as_str().unwrap();
    let (tx, rx) = async_channel::bounded::<Value>(128);
    let message = tx.clone();
    let titles = tx.clone();
    let nav = tx.clone();
    let popup = tx.clone();
    let download = tx.clone();
    let completed = tx.clone();
    let policy = Rc::new(options.clone());
    let download_policy = policy.clone();
    let popup_policy = policy.clone();
    let title = Rc::new(RefCell::new(None));
    let stored = title.clone();
    let origins = options.message_origins.clone();
    let resource_urls = options
        .resources
        .keys()
        .map(|url| {
            if cfg!(windows) {
                format!("http://{}", url.replacen("://", ".", 1))
            } else {
                url.clone()
            }
        })
        .collect::<BTreeSet<_>>();
    let resource_events = tx.clone();
    let popups = Rc::new(Cell::new(options.allow_popups));
    let allow_popup = popups.clone();
    let [r, g, b, a] = options.background;
    let lifecycle = tx.clone();
    let mut builder = WebViewBuilder::new()
        .with_visible(false)
        .with_incognito(options.incognito)
        .with_autoplay(!options.media_requires_gesture)
        .with_devtools(options.devtools)
        .with_hotkeys_zoom(options.enable_zoom)
        .with_background_color((r, g, b, a))
        .with_navigation_handler(move |url| {
            let allowed = url == "about:blank"
                || resource_urls.contains(&url)
                || policy.permits_resource(&url)
                || (cfg!(windows)
                    && policy
                        .custom_schemes
                        .iter()
                        .any(|s| url.starts_with(&format!("http://{s}.local/"))))
                || validate_url(&url, &policy).is_ok();
            let kind = if allowed { "navigation" } else { "blocked" };
            let _ = nav.try_send(json!({"kind":kind,"data":url}));
            allowed
        })
        .with_new_window_req_handler(move |url, _| {
            let _ = popup.try_send(json!({"kind":"popup","data":url}));
            if allow_popup.get() && validate_url(&url, &popup_policy).is_ok() {
                NewWindowResponse::Allow
            } else {
                NewWindowResponse::Deny
            }
        })
        .with_download_started_handler(move |url, path| {
            let _ = download.try_send(json!({"kind":"download","data":url}));
            let Some(dir) = &download_policy.download_directory else {
                return false;
            };
            let Some(filename) = path.file_name() else {
                return false;
            };
            if validate_url(&url, &download_policy).is_err() {
                return false;
            }
            let target = dir.join(filename);
            // Reject even a dangling symbolic link.
            if !std::fs::symlink_metadata(&target)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return false;
            }
            *path = target;
            let data = json!({"url":url,"path":path});
            let _ = download.try_send(json!({"kind":"downloadStarted","data":data}));
            true
        })
        .with_download_completed_handler(move |url, path, success| {
            let data = json!({"url":url,"path":path,"success":success});
            let _ = completed.try_send(json!({"kind":"downloadFinished","data":data}));
        })
        .with_document_title_changed_handler(move |text| {
            let _ = titles.try_send(json!({"kind":"title","data":text}));
            *stored.borrow_mut() = Some(text);
        })
        .with_on_page_load_handler(move |phase, url| {
            let kind = match phase {
                PageLoadEvent::Started => "started",
                PageLoadEvent::Finished => "finished",
            };
            let _ = tx.try_send(json!({"kind":kind,"data":url}));
        })
        .with_ipc_handler(move |request| {
            if request.body().len() > 1024 * 1024 {
                return;
            }
            let Ok(url) = Url::parse(&request.uri().to_string()) else {
                return;
            };
            if !origins.contains(&url.origin().ascii_serialization()) {
                return;
            }
            if let Ok(event) = serde_json::from_str::<Event>(request.body())
                && matches!(event.kind.as_str(), "message" | "console")
            {
                let _ = message.try_send(json!(event));
            }
        });
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        builder = builder.with_browser_accelerator_keys(options.browser_shortcuts);
    }
    let mut schemes = BTreeMap::<_, BTreeMap<_, _>>::new();
    for (key, item) in &options.resources {
        let uri = Url::parse(key)?;
        schemes.entry(uri.scheme().to_string()).or_default().insert(
            key.clone(),
            (item.mime.clone(), STANDARD.decode(&item.body)?),
        );
    }
    let pending = Rc::new(RefCell::new(BTreeMap::new()));
    for scheme in &options.custom_schemes {
        schemes.entry(scheme.clone()).or_default();
    }
    for (scheme, items) in schemes {
        let pending = pending.clone();
        let dynamic = options.custom_schemes.contains(&scheme);
        let events = resource_events.clone();
        let app = _cx.to_async();
        builder = builder.with_asynchronous_custom_protocol(scheme,move |_,req,responder|{
            let url=req.uri().to_string();
            if let Some((mime,body))=items.get(&url){
                send_resource(responder,Some((mime,body.clone())));
                return
            }
            if !dynamic || req.uri().authority().map(|a| a.as_str())!=Some("local") || pending.borrow().len()>=32 {
                send_resource(responder,None);
                return
            }
            let token=NEXT.fetch_add(1,Ordering::Relaxed).to_string();
            let headers=req.headers().iter().filter_map(|(k,v)|Some((k.as_str(),v.to_str().ok()?))).collect::<BTreeMap<_,_>>();
            let data=json!({"token":token,"url":url,"method":req.method().as_str(),"body":STANDARD.encode(req.body()),"headers":headers});
            if events.try_send(json!({"kind":"resource","data":data})).is_err(){send_resource(responder,None);return}
            pending.borrow_mut().insert(token.clone(),responder);
            let weak=Rc::downgrade(&pending);
            app.spawn(async move|cx|{
                cx.background_executor().timer(Duration::from_secs(15)).await;
                if let Some(active)=weak.upgrade() {
                    let expired=active.borrow_mut().remove(&token);
                    if let Some(job)=expired{send_resource(job,None)}
                }
            }).detach();
        });
    }
    if !options.javascript {
        builder = builder.with_javascript_disabled()
    }
    if let Some(ua) = &options.user_agent {
        builder = builder.with_user_agent(ua)
    }
    if !start.is_empty() {
        builder = builder.with_initialization_script(start)
    }
    if !end.is_empty() {
        builder = builder.with_initialization_script(format!(
            "document.addEventListener('DOMContentLoaded',()=>{{{end}\n}},{{once:true}})"
        ))
    }
    let browser = Rc::new(Browser {
        window: window.window_handle(),
        layer: Cell::new(None),
        focused: Cell::new(false),
        filters: async_lock::Mutex::new(
            (!options.blocked_prefixes.is_empty()).then(|| options.blocked_prefixes.clone()),
        ),
        pending,
        popups,
        view: builder.build_as_child(window)?,
        #[cfg(not(windows))]
        states: RefCell::default(),
        #[cfg(not(windows))]
        transfers: RefCell::default(),
        events: rx,
        title,
    });
    #[cfg(not(windows))]
    {
        if options.download_directory.is_some() {
            browser
                .transfers
                .replace(unix::Transfers::observe(&browser.view, lifecycle.clone()));
        }
        unix::observe(&browser.view, lifecycle);
        let weak = Rc::downgrade(&browser);
        _cx.spawn(async move |cx| {
            while weak.upgrade().is_some() {
                for _ in 0..64 {
                    if !gtk::events_pending() {
                        break;
                    }
                    gtk::main_iteration_do(false);
                }
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        })
        .detach();
    }
    #[cfg(windows)]
    win::observe(&browser.view, lifecycle)?;
    VIEWS.with_borrow_mut(|views| views.insert(id, browser));
    Ok(())
}
pub async fn invoke(r: Value) -> Result<Value> {
    let id = r["id"].as_u64().context("Missing id")? as u32;
    if r["op"] == "close" {
        if let Some(browser) = VIEWS.with_borrow_mut(|views| views.remove(&id)) {
            browser.events.close();
            for job in browser.pending.take().into_values() {
                send_resource(job, None)
            }
        }
        return Ok(Value::Null);
    }
    let browser = VIEWS
        .with_borrow(|views| views.get(&id).cloned())
        .context("WebView closed")?;
    let view = &browser.view;
    let text = |k: &str| r[k].as_str().unwrap_or_default();
    // Both WebKitGTK and WebView2 install rules asynchronously. Gate the
    // first navigation, including concurrent loads, until filtering is live.
    if matches!(text("op"), "load" | "html") {
        let mut filters = browser.filters.lock().await;
        if let Some(prefixes) = filters.as_ref() {
            #[cfg(windows)]
            win::filter(view, prefixes).await?;
            #[cfg(not(windows))]
            unix::filter(view, prefixes).await?;
            *filters = None;
        }
    }
    match text("op") {
        "viewport" => {
            let w = r["width"].as_u64().context("Missing width")? as f64;
            let h = r["height"].as_u64().context("Missing height")? as f64;
            view.set_visible(false)?;
            browser.layer.set(None);
            if browser.focused.replace(false) {
                view.focus_parent()?;
            }
            view.set_bounds(Rect {
                position: LogicalPosition::new(0., 0.).into(),
                size: LogicalSize::new(w, h).into(),
            })?;
        }
        "place" => {
            let [x, y, width, height, scale]: [f32; 5] = serde_json::from_value(r["rect"].clone())?;
            let visible = width > 0. && height > 0.;
            if visible {
                view.set_bounds(Rect {
                    position: LogicalPosition::new(x, y).into(),
                    size: LogicalSize::new(width, height).into(),
                })?;
                // Keep the page's layout viewport intact while scrolling its parent.
                let clip: Option<[f32; 4]> = serde_json::from_value(r["clip"].clone())?;
                native::clip(view, clip.filter(|c| *c != [0., 0., width, height]), scale)?;
            }
            let layer = visible.then(|| r["layer"].as_u64().unwrap_or_default());
            if browser.layer.replace(layer) != layer {
                view.set_visible(visible)?;
                if visible {
                    let mut siblings = VIEWS.with_borrow(|views| {
                        views
                            .values()
                            .filter(|v| v.window == browser.window)
                            .filter_map(|v| Some((v.layer.get()?, v.clone())))
                            .collect::<Vec<_>>()
                    });
                    siblings.sort_by_key(|(z, _)| *z);
                    for (_, sibling) in siblings {
                        native::raise(&sibling.view)?;
                    }
                }
            }
            let focused = visible && r["focused"] == true;
            if browser.focused.replace(focused) != focused {
                if focused {
                    view.focus()?
                } else {
                    view.focus_parent()?
                }
            }
        }
        "popups" => browser.popups.set(r["enabled"] == true),
        "resource" => {
            let response = if r["value"].is_null() {
                None
            } else {
                Some((
                    r["value"]["mime"].as_str().context("Missing MIME type")?,
                    STANDARD.decode(r["value"]["body"].as_str().context("Missing bytes")?)?,
                ))
            };
            let job = browser
                .pending
                .borrow_mut()
                .remove(text("token"))
                .context("Resource request expired")?;
            send_resource(job, response)
        }
        "event" => return Ok(browser.events.recv().await?),
        "url" => return Ok(json!(view.url()?)),
        "title" => return Ok(json!(browser.title.borrow().clone())),
        "back" => view.evaluate_script("history.back()")?,
        "forward" => view.evaluate_script("history.forward()")?,
        "reload" => view.reload()?,
        "stop" => view.evaluate_script("window.stop()")?,
        "zoom" => view.zoom(r["factor"].as_f64().context("Invalid zoom")?)?,
        "html" => {
            let mut html = String::new();
            if let Some(base) = r["base"].as_str() {
                let url = Url::parse(base)?;
                html = format!(
                    "<base href=\"{}\">",
                    url.as_str().replace('&', "&amp;").replace('"', "&quot;")
                );
            }
            html.push_str(text("html"));
            view.load_html(&html)?
        }
        "load" => {
            let mut headers = wry::http::HeaderMap::new();
            for (name, v) in r["headers"].as_object().context("Invalid headers")? {
                headers.insert(
                    wry::http::HeaderName::from_bytes(name.as_bytes())?,
                    v.as_str().unwrap_or_default().parse()?,
                );
            }
            if headers.is_empty() {
                view.load_url(text("url"))?
            } else {
                view.load_url_with_headers(text("url"), headers)?
            }
        }
        "eval" => {
            let (tx, rx) = async_channel::bounded(1);
            view.evaluate_script_with_callback(text("source"), move |result| {
                let _ = tx.try_send(result);
            })?;
            let reply = rx.recv().await?;
            return Ok(if reply.is_empty() || reply == "undefined" {
                Value::Null
            } else {
                serde_json::from_str(&reply)?
            });
        }
        "print" => view.print()?,
        "background" => {
            let [red, g, b, a]: [u8; 4] = serde_json::from_value(r["background"].clone())?;
            view.set_background_color((red, g, b, a))?
        }
        "clearData" => view.clear_all_browsing_data()?,
        "cookies" => {
            return Ok(json!(
                view.cookies_for_url(text("url"))?
                    .into_iter()
                    .map(|c| Cookie {
                        name: c.name().into(),
                        value: c.value().into(),
                        path: c.path().unwrap_or("/").into(),
                        domain: c.domain().unwrap_or_default().into(),
                        secure: c.secure().unwrap_or(false),
                        http_only: c.http_only().unwrap_or(false)
                    })
                    .collect::<Vec<_>>()
            ));
        }
        "setCookie" | "deleteCookie" => {
            let cookie: Cookie = serde_json::from_value(r["cookie"].clone())?;
            let item = wry::cookie::Cookie::build((cookie.name, cookie.value))
                .domain(cookie.domain)
                .path(cookie.path)
                .secure(cookie.secure)
                .http_only(cookie.http_only)
                .build();
            if text("op") == "setCookie" {
                view.set_cookie(&item)?
            } else {
                view.delete_cookie(&item)?
            }
        }
        #[cfg(windows)]
        _ => return win::invoke(view, &r).await,
        #[cfg(not(windows))]
        _ => return unix::invoke(&browser, &r).await,
    }
    Ok(Value::Null)
}
