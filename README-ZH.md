# MAUI WebView

[English](https://github.com/maui-rs/maui_webview/blob/main/README.md) · 简体中文

嵌入网页，通过 Rust 控制导航、加载内置 HTML、执行 JavaScript 和接收浏览器事件。

## 开始使用

在 MAUI 项目目录下运行以下命令：

```sh
maui add maui_webview
```

## 用法

在视图首次渲染时创建控制器，保存在视图状态中。`window` 和 `cx` 由 MAUI 提供。

```rust
use maui_webview::{Options, WebView};

let browser = cx.service::<WebView>().expect("maui_webview");
let controller = browser.create(Options::default(), window, cx)?;
let view = controller.element();
controller.html("<h1>Hello, MAUI</h1>", None).await?;
```

## 平台与配置

支持 Android、iOS、macOS、Windows、Linux、FreeBSD、鸿蒙和 Web。

将 `controller.element()` 加入布局。用 `load` 加载网址，`load_request` 设置请求头或 POST 数据，`next_event` 接收加载、标题和消息事件。移出布局后视图自动隐藏，结束会话时调用 `close`。宿主重建后，如果 `is_closed()` 返回 `true`，请重新创建控制器。使用平台专有能力前先检查 `Capabilities::current()`。

- Android 使用系统 WebView，加载网络页面需要 `android.permission.INTERNET`。鸿蒙使用 ArkWeb，需要 `ohos.permission.INTERNET`。这两个平台的 POST 请求不支持自定义请求头。
- iOS 和 macOS 使用 WKWebView。Windows 需安装 WebView2 Runtime。Linux 和 FreeBSD 使用 GTK 3、WebKitGTK 4.1 及 X11。
- Web 使用 iframe，目标网站必须允许嵌入。读取文档或 JavaScript 返回值受浏览器同源策略限制。iframe 无法设置任意请求头或提供独立的私密会话。
- `html` 只用于加载可信内容。需要页面消息时，在 `channels` 中添加通道名称，在 `message_origins` 中列出可信来源的完整协议、域名和端口。默认不开放消息通道。原生平台可通过 `navigation_origins` 限制导航来源。

## 脚本和下载

用 `evaluate` 执行表达式，用 `call_async` 执行可等待 Promise 的函数体。iOS 和 macOS 支持通过 `Script::world` 和 `evaluate_in` 指定独立的 JavaScript 环境。Android、iOS、macOS 和 Web 可用 `replace_scripts` 替换后续页面的脚本。Web 端在同源页面加载完成后注入脚本，使用 `Options::iframe` 设置标题、权限、来源策略和全屏选项。

默认由应用监听 `download` 事件并处理下载。Apple 平台、Windows、Linux 和 FreeBSD 可将 `download_directory` 设为已存在的绝对目录，自动保存文件。通过 `downloadStarted` 和 `downloadFinished` 了解下载结果，通过 `downloadProgress` 接收下载进度。Web 端需启用 `iframe.allow_downloads`，下载行为由浏览器控制。

离屏运行时只需保留控制器。截图前用 `set_viewport(width, height)` 设置视口大小，用完后调用 `close`。可用 `WebView::clear_data` 清除共享网站数据，无需保留控制器。Windows 可通过 `devtools` 和 `browser_shortcuts` 控制开发者工具和浏览器快捷键。

## 消息与浏览器控制

在 `channels` 中加入 `Inbox`，在 `message_origins` 中指定可信页面的完整来源。页面调用 `Inbox.postMessage(value)` 发送单向消息，调用 `await Inbox.call(value)` 等待返回值。应用通过 `next_event()` 读取消息，对带请求编号的消息调用 `reply`。请求在 30 秒后或页面关闭时失效。

用 `resources` 和 `Resource::new` 提供 `app-docs://local/index.html` 这样的内置页面，页面可使用相对路径引用脚本和图片。动态内容可在 `custom_schemes` 中注册 `app-` 开头的协议。用 `ResourceRequest::from_event` 解析 `resource` 事件，在 15 秒内调用 `respond`。Android 还可通过 `intercept_origins` 拦截指定来源的 HTTP 请求。

按平台能力启用 `intercept_dialogs`、`intercept_files` 或 `request_permissions`，用 `answer` 和 `Decision` 回复请求。摄像头和麦克风还需要可信来源、应用明确同意和系统授权。

通过 `Capabilities::current()` 查询导出、历史记录和请求处理能力。`screenshot()` 返回当前视口的 PNG，`pdf()` 返回 PDF 数据，`archive()` 使用引擎的原生归档格式。Android 的 PDF 仅包含当前视口。保存 `NavigationState` 后可在同一控制器中恢复页面，释放该对象时自动释放原生快照。
