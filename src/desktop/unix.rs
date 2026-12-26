use super::*;
use gtk::gio::{Cancellable, prelude::InputStreamExtManual};
use std::io::Read;
use webkit2gtk::{
    BackForwardListExt, BackForwardListItemExt, SaveMode, SettingsExt, SnapshotOptions,
    SnapshotRegion, WebContextExt, WebViewExt,
};
use wry::WebViewExtUnix;

pub(super) async fn invoke(browser: &Browser, r: &Value) -> Result<Value> {
    let web = browser.view.webview();
    let op = r["op"].as_str().context("Missing operation")?;
    match op {
        "history" | "go" => {
            let list = web
                .back_forward_list()
                .context("Missing back/forward list")?;
            let count = list.length();
            let current = if count == 0 {
                -1
            } else {
                list.back_list_with_limit(count).len() as i32
            };
            if op == "history" {
                let entries = (0..count)
                    .map(|i| {
                        list.nth_item(i as i32 - current)
                            .and_then(|item| item.uri())
                            .map(|u| u.to_string())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>();
                return Ok(json!(History { current, entries }));
            }
            let index = r["index"].as_u64().context("Missing index")?;
            ensure!(index < u64::from(count), "Invalid history index");
            let item = list
                .nth_item(index as i32 - current)
                .context("History unavailable")?;
            web.go_to_back_forward_list_item(&item)
        }
        "saveState" | "restoreState" | "forgetState" => {
            let token = r["token"].as_u64().context("Missing token")?;
            let mut states = browser.states.borrow_mut();
            if op == "saveState" {
                ensure!(states.len() < 16, "Too many snapshots");
                states.insert(
                    token,
                    web.session_state().context("Missing navigation state")?,
                );
            } else if op == "restoreState" {
                web.restore_session_state(states.get(&token).context("Snapshot expired")?);
                if let Some(item) = web.back_forward_list().and_then(|list| list.current_item()) {
                    web.go_to_back_forward_list_item(&item);
                }
            } else {
                states.remove(&token);
            }
        }
        "screenshot" => {
            let (tx, rx) = async_channel::bounded(1);
            web.snapshot(
                SnapshotRegion::Visible,
                SnapshotOptions::empty(),
                None::<&Cancellable>,
                move |result| {
                    let _ = tx.try_send(result.map_err(|e| e.to_string()).and_then(|surface| {
                        let mut bytes = Vec::new();
                        surface
                            .write_to_png(&mut bytes)
                            .map_err(|e| e.to_string())?;
                        Ok(STANDARD.encode(bytes))
                    }));
                },
            );
            return Ok(json!(rx.recv().await?.map_err(anyhow::Error::msg)?));
        }
        "archive" => {
            let (tx, rx) = async_channel::bounded(1);
            web.save(SaveMode::Mhtml, None::<&Cancellable>, move |result| {
                let _ = tx.try_send(result.map_err(|e| e.to_string()).and_then(|stream| {
                    let mut bytes = Vec::new();
                    stream
                        .into_read()
                        .read_to_end(&mut bytes)
                        .map_err(|e| e.to_string())?;
                    Ok(STANDARD.encode(bytes))
                }));
            });
            return Ok(json!(rx.recv().await?.map_err(anyhow::Error::msg)?));
        }
        "javascript" => web
            .settings()
            .context("No browser settings")?
            .set_enable_javascript(r["enabled"] == true),
        "muted" => web.set_is_muted(r["enabled"] == true),
        "userAgent" => web
            .settings()
            .context("No browser settings")?
            .set_user_agent(r["value"].as_str()),
        "clearCache" => web.context().context("No browser context")?.clear_cache(),
        "mediaGesture" => web
            .settings()
            .context("No browser settings")?
            .set_media_playback_requires_user_gesture(r["enabled"] == true),
        _ => anyhow::bail!("Operation unavailable in WebKitGTK: {op}"),
    }
    Ok(Value::Null)
}

pub(super) struct Transfers(webkit2gtk::WebContext, Option<gtk::glib::SignalHandlerId>);

impl Drop for Transfers {
    fn drop(&mut self) {
        use gtk::glib::prelude::ObjectExt;
        if let Some(signal) = self.1.take() {
            self.0.disconnect(signal);
        }
    }
}
impl Transfers {
    pub(super) fn observe(
        view: &wry::WebView,
        events: async_channel::Sender<Value>,
    ) -> Option<Self> {
        use gtk::glib::prelude::ObjectExt;
        use webkit2gtk::{DownloadExt, URIRequestExt};
        let web = view.webview();
        let context = web.context()?;
        let owner = web.downgrade();
        let signal=context.connect_download_started(move|_,job|{
            let Some(web)=owner.upgrade() else{return};
            if job.web_view().as_ref()!=Some(&web) {return}
            let Some(url)=job.request().and_then(|request|request.uri()) else{return};
            let updates=events.clone();
            job.connect_estimated_progress_notify(move|job|{
                let data=json!({"url":url.as_str(),"received":job.received_data_length(),"fraction":job.estimated_progress()});
                let _=updates.try_send(json!({"kind":"downloadProgress","data":data}));
            });
        });
        Some(Self(context, Some(signal)))
    }
}

pub(super) fn observe(view: &wry::WebView, events: async_channel::Sender<Value>) {
    let web = view.webview();
    let progress = events.clone();
    web.connect_estimated_load_progress_notify(move |view| {
        let _ = progress.try_send(json!({"kind":"progress","data":view.estimated_load_progress()}));
    });
    let close = events.clone();
    web.connect_close(move |_| {
        let _ = close.try_send(json!({"kind":"closeRequested","data":true}));
    });
    let enter = events.clone();
    web.connect_enter_fullscreen(move |_| {
        let _ = enter.try_send(json!({"kind":"fullscreen","data":true}));
        false
    });
    let leave = events.clone();
    web.connect_leave_fullscreen(move |_| {
        let _ = leave.try_send(json!({"kind":"fullscreen","data":false}));
        false
    });
    web.connect_web_process_terminated(move |_, reason| {
        let _ = events.try_send(json!({"kind":"terminated","data":format!("{reason:?}")}));
    });
}

// The high-level GTK crate omits WebKitUserContentFilterStore. Keep its FFI
// and all GLib objects on the owning GTK thread until compilation completes.
pub(super) async fn filter(view: &wry::WebView, prefixes: &BTreeSet<String>) -> Result<()> {
    use gtk::glib::{self, translate::*};
    use std::{ffi::CString, ptr};
    use webkit2gtk::ffi;
    struct Compilation {
        _directory: tempfile::TempDir,
        manager: webkit2gtk::UserContentManager,
        complete: async_channel::Sender<Result<()>>,
    }
    unsafe extern "C" fn finish(
        source: *mut glib::gobject_ffi::GObject,
        result: *mut gtk::gio::ffi::GAsyncResult,
        data: *mut std::ffi::c_void,
    ) {
        // SAFETY: save invokes this callback once on the original context with
        // the boxed state and its own store. Finish returns an owned filter.
        unsafe {
            let state = Box::from_raw(data.cast::<Compilation>());
            let mut error = ptr::null_mut();
            let filter = ffi::webkit_user_content_filter_store_save_finish(
                source.cast(),
                result,
                &mut error,
            );
            let response = if !error.is_null() {
                let err: glib::Error = from_glib_full(error);
                Err(anyhow::anyhow!("{err}"))
            } else if filter.is_null() {
                Err(anyhow::anyhow!("Content filter unavailable"))
            } else {
                ffi::webkit_user_content_manager_add_filter(state.manager.to_glib_none().0, filter);
                ffi::webkit_user_content_filter_unref(filter);
                Ok(())
            };
            glib::gobject_ffi::g_object_unref(source);
            let _ = state.complete.try_send(response);
        }
    }
    let rules=prefixes.iter().map(|prefix|{
        let mut expression=String::from("^");
        for ch in prefix.chars(){
            if ".+?[](){}^$|\\".contains(ch){expression.push('\\');}
            expression.push(ch);
        }
        json!({"trigger":{"url-filter":expression,"url-filter-is-case-sensitive":true},"action":{"type":"block"}})
    }).collect::<Vec<_>>();
    let directory = tempfile::tempdir()?;
    let path = CString::new(directory.path().as_os_str().as_encoded_bytes())?;
    let data = glib::Bytes::from_owned(serde_json::to_vec(&rules)?);
    let manager = view
        .webview()
        .user_content_manager()
        .context("Missing content manager")?;
    let (complete, rx) = async_channel::bounded(1);
    let state = Box::new(Compilation {
        _directory: directory,
        manager,
        complete,
    });
    // SAFETY: the store owns the async operation and retains the source
    // bytes. Its original reference and the completion state go to finish.
    unsafe {
        let store = ffi::webkit_user_content_filter_store_new(path.as_ptr());
        ensure!(!store.is_null(), "Failed to create rule store");
        ffi::webkit_user_content_filter_store_save(
            store,
            c"maui".as_ptr(),
            data.to_glib_none().0,
            ptr::null_mut(),
            Some(finish),
            Box::into_raw(state).cast(),
        );
    }
    rx.recv().await?
}

fn container(view: &wry::WebView) -> Result<gtk::Widget> {
    use gtk::prelude::WidgetExt;
    view.webview()
        .toplevel()
        .context("Missing WebKitGTK child window")
}
pub(super) fn clip(view: &wry::WebView, clip: Option<[f32; 4]>, _scale: f32) -> Result<()> {
    use gtk::prelude::WidgetExt;
    // GDK accepts logical coordinates and applies the widget scale itself.
    let region = clip.map(|[x, y, w, h]| {
        let (left, top) = (x.round() as i32, y.round() as i32);
        cairo::Region::create_rectangle(&cairo::RectangleInt::new(
            left,
            top,
            (x + w).round() as i32 - left,
            (y + h).round() as i32 - top,
        ))
    });
    let window = container(view)?;
    window.shape_combine_region(region.as_ref());
    window.input_shape_combine_region(region.as_ref());
    Ok(())
}
pub(super) fn raise(view: &wry::WebView) -> Result<()> {
    use gtk::prelude::WidgetExt;
    container(view)?
        .window()
        .context("WebKitGTK is not realized")?
        .raise();
    Ok(())
}
