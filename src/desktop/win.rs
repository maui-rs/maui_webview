use super::*;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_8, ICoreWebView2Settings2},
};
use windows::core::{HSTRING, Interface};
use wry::WebViewExtWindows;

// Use the embedded WebView2 instance. No debugging port is opened.
async fn page(web: &ICoreWebView2, method: &str, params: Value) -> Result<Value> {
    let (send, recv) = async_channel::bounded(1);
    let handler =
        CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, body| {
            let _ = send.try_send(result.map(|()| body));
            Ok(())
        }));
    // SAFETY: WebView2 copies both strings and retains the completion handler.
    unsafe {
        web.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params.to_string()),
            &handler,
        )?
    }
    let response: Value = serde_json::from_str(&recv.recv().await??)?;
    ensure!(
        response.get("error").is_none(),
        "WebView2 rejected {method}"
    );
    Ok(response)
}

pub(super) async fn invoke(view: &wry::WebView, r: &Value) -> Result<Value> {
    let web = view.webview();
    let op = r["op"].as_str().context("Missing operation")?;
    let enabled = r["enabled"] == true;
    match op {
        "clearCache" => {
            page(&web, "Network.clearBrowserCache", json!({})).await?;
        }
        "clearHistory" => {
            page(&web, "Page.resetNavigationHistory", json!({})).await?;
        }
        "history" | "go" => {
            let history = page(&web, "Page.getNavigationHistory", json!({})).await?;
            let entries = history["entries"].as_array().context("No history")?;
            if op == "history" {
                return Ok(
                    json!({"current":history["currentIndex"],"entries":entries.iter().map(|e|&e["url"]).collect::<Vec<_>>() }),
                );
            }
            let index = r["index"].as_u64().context("Missing index")? as usize;
            let entry = entries.get(index).context("History index out of bounds")?;
            page(
                &web,
                "Page.navigateToHistoryEntry",
                json!({"entryId":entry["id"]}),
            )
            .await?;
        }
        "archive" => {
            let result = page(&web, "Page.captureSnapshot", json!({"format":"mhtml"})).await?;
            return Ok(json!(
                STANDARD.encode(result["data"].as_str().context("No archive data")?)
            ));
        }
        "pdf" | "screenshot" => {
            let method = if op == "pdf" {
                "Page.printToPDF"
            } else {
                "Page.captureScreenshot"
            };
            return Ok(page(&web, method, json!({})).await?["data"].take());
        }
        // SAFETY: all operations run on the MAUI thread that owns the COM view.
        "javascript" => unsafe { web.Settings()?.SetIsScriptEnabled(enabled)? },
        "muted" => unsafe { web.cast::<ICoreWebView2_8>()?.SetIsMuted(enabled)? },
        "enableZoom" => unsafe { web.Settings()?.SetIsZoomControlEnabled(enabled)? },
        "contextMenu" => unsafe { web.Settings()?.SetAreDefaultContextMenusEnabled(enabled)? },
        "userAgent" => unsafe {
            let agent = HSTRING::from(r["value"].as_str().unwrap_or(""));
            web.Settings()?
                .cast::<ICoreWebView2Settings2>()?
                .SetUserAgent(&agent)?;
        },
        _ => anyhow::bail!("Operation unavailable in WebView2: {op}"),
    }
    Ok(Value::Null)
}

pub(super) async fn filter(view: &wry::WebView, prefixes: &BTreeSet<String>) -> Result<()> {
    let web = view.webview();
    let urls = prefixes
        .iter()
        .map(|url| format!("{url}*"))
        .collect::<Vec<_>>();
    page(&web, "Network.enable", json!({})).await?;
    page(&web, "Network.setBlockedURLs", json!({"urls":urls})).await?;
    Ok(())
}

pub(super) fn observe(view: &wry::WebView, events: async_channel::Sender<Value>) -> Result<()> {
    use webview2_com::{
        BytesReceivedChangedEventHandler, DownloadStartingEventHandler,
        Microsoft::Web::WebView2::Win32::ICoreWebView2_4, take_pwstr,
    };
    use webview2_com::{
        ContainsFullScreenElementChangedEventHandler, ProcessFailedEventHandler,
        WindowCloseRequestedEventHandler,
    };
    let transfers = events.clone();
    let close = events.clone();
    let terminated = events.clone();
    let web = view.webview();
    let mut token = 0;
    // SAFETY: the view retains the COM handlers, which hold only queue senders.
    unsafe {
        if let Ok(engine) = web.cast::<ICoreWebView2_4>() {
            engine.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let operation = args.DownloadOperation()?;
                    let mut address = windows::core::PWSTR::null();
                    operation.Uri(&mut address)?;
                    let url = take_pwstr(address);
                    let updates = transfers.clone();
                    let mut registration = 0;
                    operation.add_BytesReceivedChanged(
                        &BytesReceivedChangedEventHandler::create(Box::new(move |op, _| {
                            let Some(op) = op else { return Ok(()) };
                            let mut received = 0;
                            let mut total = 0;
                            op.BytesReceived(&mut received)?;
                            op.TotalBytesToReceive(&mut total)?;
                            let fraction = (total > 0).then(|| received as f64 / total as f64);
                            let data = json!({"url":url,"received":received,"fraction":fraction});
                            let _ =
                                updates.try_send(json!({"kind":"downloadProgress","data":data}));
                            Ok(())
                        })),
                        &mut registration,
                    )?;
                    Ok(())
                })),
                &mut token,
            )?;
        }
        web.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                let _ = close.try_send(json!({"kind":"closeRequested","data":true}));
                Ok(())
            })),
            &mut token,
        )?;
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                let _ = terminated.try_send(json!({"kind":"terminated","data":true}));
                Ok(())
            })),
            &mut token,
        )?;
        web.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    let mut active = Default::default();
                    sender.ContainsFullScreenElement(&mut active)?;
                    let _ = events.try_send(json!({"kind":"fullscreen","data":active.as_bool()}));
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

// Wry creates a dedicated child HWND for each WebView2 controller.
fn container(view: &wry::WebView) -> Result<windows::Win32::Foundation::HWND> {
    let mut window = windows::Win32::Foundation::HWND::default();
    // SAFETY: the live controller writes one handle on its owning UI thread.
    unsafe {
        view.controller().ParentWindow(&mut window)?;
    }
    ensure!(!window.0.is_null(), "Missing WebView2 container");
    Ok(window)
}
pub(super) fn clip(view: &wry::WebView, clip: Option<[f32; 4]>, scale: f32) -> Result<()> {
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    let window = container(view)?;
    let physical = |value: f32| (value * scale).round() as i32;
    // SAFETY: a successful SetWindowRgn transfers ownership of the new region
    // to Windows. On failure we still own it and must release it here.
    unsafe {
        let region = if let Some([x, y, w, h]) = clip {
            let area = CreateRectRgn(physical(x), physical(y), physical(x + w), physical(y + h));
            ensure!(!area.0.is_null(), "Cannot allocate WebView clip");
            Some(area)
        } else {
            None
        };
        if SetWindowRgn(window, region, true) == 0 {
            if let Some(area) = region {
                let _ = DeleteObject(area.into());
            }
            anyhow::bail!("Could not clip WebView2");
        }
    }
    Ok(())
}

pub(super) fn raise(view: &wry::WebView) -> Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };
    let window = container(view)?;
    // SAFETY: only restack the live controller's child window.
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )?;
    }
    Ok(())
}
