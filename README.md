# MAUI WebView

English · [简体中文](https://github.com/maui-rs/maui_webview/blob/main/README-ZH.md)

Display a web page in your app. Navigate, load bundled HTML, run JavaScript and receive browser events from Rust.

## Getting started

Run this command in your MAUI project directory.

```sh
maui add maui_webview
```

## Usage

Create the controller once and keep it in view state. MAUI supplies `window` and `cx`.

```rust
use maui_webview::{Options, WebView};

let browser = cx.service::<WebView>().expect("maui_webview");
let controller = browser.create(Options::default(), window, cx)?;
let view = controller.element();
controller.html("<h1>Hello, MAUI</h1>", None).await?;
```

## Platforms and configuration

This plugin supports Android, iOS, macOS, Windows, Linux, FreeBSD, HarmonyOS and Web.

Add `controller.element()` to your layout. Use `load` for a URL, `load_request` for headers or POST data and `next_event` to receive load, title and message events. Removing the element from the layout automatically hides the view. Call `close` to end the session. If the host was recreated and `is_closed()` returns `true`, create a new controller. Check `Capabilities::current()` before relying on a platform feature.

- Android uses the system WebView and needs `android.permission.INTERNET` for remote pages. HarmonyOS uses ArkWeb and `ohos.permission.INTERNET`. These engines do not accept custom headers with POST.
- iOS and macOS use WKWebView. Windows needs the WebView2 Runtime. Linux and FreeBSD use GTK 3 and WebKitGTK 4.1 with X11.
- Web embeds an iframe. The page must allow embedding. Access to its document and JavaScript results is subject to the browser's same-origin policy. An iframe cannot set arbitrary request headers or provide a private session.
- Only load trusted HTML with `html`. Add channel names to `channels` and exact trusted origins to `message_origins`. Leave the sets empty when no messages are needed. Restrict navigation with `navigation_origins` on native platforms.

## Scripts and downloads

Use `evaluate` for an expression or `call_async` for a JavaScript function body that can await promises. On iOS and macOS, set `Script::world` and use `evaluate_in` to run code in a named JavaScript world. Android, iOS, macOS and Web can replace scripts for subsequent pages with `replace_scripts`. The Web adapter installs scripts after same-origin pages load. Use `Options::iframe` to configure its title, permissions, referrer policy and fullscreen support.

Native downloads require explicit handling. Listen for `download` events or set `download_directory` to an existing absolute directory on Apple platforms, Windows, Linux and FreeBSD to save files. Watch `downloadStarted` and `downloadFinished` for the result. Use `downloadProgress` to track the transfer. Web downloads require `iframe.allow_downloads` and follow browser policy.

For an offscreen session, keep the controller without mounting its element. Use `set_viewport(width, height)` to set the capture size and call `close` when finished. Use `WebView::clear_data` to clear shared website data without retaining a controller. Windows apps can configure developer tools and browser shortcuts with `devtools` and `browser_shortcuts`.

## Messages and browser controls

On a trusted page, `Inbox.postMessage(value)` sends a one-way event and `await Inbox.call(value)` waits for a result. Add `Inbox` to `channels` and the exact page origin to `message_origins`. Read `next_event()` and use `reply` on messages with a request ID. Calls expire after 30 seconds or when the document closes.

Use `resources` with `Resource::new` to serve packaged pages such as `app-docs://local/index.html` with relative scripts and images. Add an `app-` scheme to `custom_schemes` for dynamic content. Parse `resource` events with `ResourceRequest::from_event` and call `respond` within 15 seconds. Android can also intercept selected HTTP origins through `intercept_origins`.

Enable `intercept_dialogs`, `intercept_files` or `request_permissions` only on supported engines. Resolve events with `answer` and a `Decision`. Capture requires a trusted origin, an explicit application decision and operating system permission.

`Capabilities::current()` reports available exports, history and request handling. `screenshot()` returns a viewport PNG, `pdf()` returns PDF bytes and `archive()` uses the engine’s native format. Android exports the current viewport to PDF. Keep `NavigationState` to restore a snapshot on the same controller. Dropping it releases the native state.
