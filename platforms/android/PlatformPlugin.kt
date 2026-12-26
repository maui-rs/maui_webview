package rs.maui.maui_webview

import android.app.Activity
import android.content.*
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.pdf.PdfDocument
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.print.PrintManager
import android.util.Base64
import android.view.View
import android.view.ViewGroup
import android.webkit.*
import android.widget.FrameLayout
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.json.*
import rs.maui.generated.MauiPluginHost

object PlatformPlugin {
    fun attach() {
        MauiPluginHost.register("maui_webview") { activity, _, args, finish ->
            val request = args.getJSONObject(0)
            if (args.length() > 1) request.put("body", args.get(1))
            invoke(activity, request, finish)
        }
    }

    private val sessions = mutableMapOf<Int, Browser>()

    fun detach() {
        sessions.values.forEach { it.destroy() }
        sessions.clear()
    }

    private fun invoke(a: Activity, r: JSONObject, done: (Any?, String?) -> Unit) {
        val id = r.getInt("id")
        when (r.getString("op")) {
            "create" -> {
                sessions.getOrPut(id) { Browser(a, r) }
                done(null, null)
            }
            "close" -> {
                sessions.remove(id)?.destroy()
                done(null, null)
            }
            else -> (sessions[id] ?: error("WebView closed")).run(r, done)
        }
    }

    private fun JSONArray.strings() = (0 until length()).map { getString(it) }.toSet()


    private class Browser(private val activity: Activity, val options: JSONObject) {
        private val web = WebView(activity)
        private val origins = options.getJSONArray("navigationOrigins").strings()
        private val events = ArrayDeque<JSONObject>()
        private val pending = ArrayDeque<(Any?, String?) -> Unit>()
        private val trusted = options.getJSONArray("messageOrigins").strings()
        private val resources = options.getJSONObject("resources")
        private val schemes = options.getJSONArray("customSchemes").strings()
        private val intercept = options.getJSONArray("interceptOrigins").strings()

        private class PendingResource {
            val ready = CountDownLatch(1)
            var data: JSONObject? = null

            fun complete(value: JSONObject?) {
                data = value
                ready.countDown()
            }
        }

        private val active = ConcurrentHashMap<String, PendingResource>()

        private fun custom(url: Uri) = url.scheme in schemes && url.authority == "local"

        private fun originOf(url: Uri): String {
            val port =
                if (url.port < 0 || url.port == if (url.scheme == "https") 443 else 80) ""
                else ":" + url.port
            return url.scheme + "://" + url.host + port
        }

        // WebView calls this on its request thread. Never wait on the Android main thread.
        private fun resolve(request: WebResourceRequest): JSONObject? {
            val url = request.url
            resources.optJSONObject(url.toString())?.let {
                return it
            }
            if ((!custom(url) && originOf(url) !in intercept) || disposed || active.size >= 32)
                return null
            if (Looper.myLooper() == Looper.getMainLooper()) return null
            val token = UUID.randomUUID().toString()
            val pending = PendingResource()
            active[token] = pending
            val args =
                JSONObject()
                    .put("token", token)
                    .put("url", url.toString())
                    .put("method", request.method)
                    .put("headers", JSONObject(request.requestHeaders))
                    .put("mainFrame", request.isForMainFrame)
            main.post { if (active.containsKey(token)) push("resource", args) }
            return try {
                if (pending.ready.await(15, TimeUnit.SECONDS)) pending.data else null
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                null
            } finally {
                active.remove(token)
            }
        }

        private val blocked = options.getJSONArray("blockedPrefixes").strings()
        private val states = mutableMapOf<Int, Bundle>()
        private val decisions = mutableMapOf<String, (Any?) -> Unit>()
        private val main = Handler(Looper.getMainLooper())
        private var custom: View? = null
        private var fullscreen: WebChromeClient.CustomViewCallback? = null
        private var zoom = 1f
        private var contextMenu = true
        private var capture: PermissionRequest? = null

        private fun request(kind: String, info: JSONObject, reply: (Any?) -> Unit) {
            if (disposed || decisions.size >= 32) {
                reply(null)
                return
            }
            val key = UUID.randomUUID().toString()
            decisions[key] = reply
            push(kind, info.put("token", key))
            main.postDelayed({ decisions.remove(key)?.invoke(null) }, 30000)
        }

        private fun cancelDecisions() {
            val pending = decisions.values.toList()
            decisions.clear()
            pending.forEach { it(null) }
        }

        private fun exitFullscreen() {
            val view = custom ?: return
            (view.parent as? ViewGroup)?.removeView(view)
            val callback = fullscreen
            fullscreen = null
            custom = null
            callback?.onCustomViewHidden()
            push("fullscreen", false)
        }

        private fun color(c: JSONArray) {
            web.setBackgroundColor(
                android.graphics.Color.argb(c.getInt(3), c.getInt(0), c.getInt(1), c.getInt(2))
            )
        }

        private fun export(done: (Any?, String?) -> Unit, bytes: () -> ByteArray) {
            Thread {
                    try {
                        val data = bytes()
                        main.post { done(data, null) }
                    } catch (e: Exception) {
                        main.post { done(null, MauiPluginHost.failure(e)) }
                    }
                }
                .start()
        }

        private var picker: ValueCallback<Array<Uri>>? = null
        @Volatile private var disposed = false
        private var startScript: androidx.webkit.ScriptHandler? = null

        private fun replaceScripts(start: String, end: String) {
            val next =
                if (start.isEmpty()) null
                else {
                    check(WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
                        "Start scripts unavailable"
                    }
                    WebViewCompat.addDocumentStartJavaScript(
                        web,
                        "if(window===top){\n$start\n}",
                        setOf("*"),
                    )
                }
            startScript?.remove()
            startScript = next
            options.put("end", end)
        }

        fun destroy() {
            disposed = true
            exitFullscreen()
            cancelDecisions()
            states.clear()
            active.values.forEach { it.complete(null) }
            active.clear()
            picker?.onReceiveValue(null)
            picker = null
            web.stopLoading()
            (web.parent as? ViewGroup)?.removeView(web)
            web.destroy()
            pending.forEach { it(null, "WebView closed") }
            pending.clear()
        }

        private fun push(kind: String, data: Any?) {
            if (disposed) return
            val value = JSONObject().put("kind", kind).put("data", data)
            if (pending.isNotEmpty()) pending.removeFirst()(value, null)
            else {
                if (events.size >= 128) events.removeFirst()
                events.addLast(value)
            }
        }

        private fun allowed(url: Uri): Boolean {
            if (url.toString() == "about:blank" || url.scheme == "data") return true
            if (resources.has(url.toString()) || custom(url)) return true
            if (blocked.any { url.toString().startsWith(it) }) return false
            if (url.scheme != "http" && url.scheme != "https") return false
            val port =
                if (url.port < 0 || url.port == if (url.scheme == "https") 443 else 80) ""
                else ":" + url.port
            return origins.isEmpty() || origins.contains(url.scheme + "://" + url.host + port)
        }

        @Suppress("SetJavaScriptEnabled")
        private fun configure() {
            val js = options.getBoolean("javascript")
            web.setOnLongClickListener { !contextMenu }
            val start = options.getString("start")
            with(web.settings) {
                javaScriptEnabled = js
                domStorageEnabled = true
                allowFileAccess = false
                allowContentAccess = false
                mediaPlaybackRequiresUserGesture = options.getBoolean("mediaRequiresGesture")
                builtInZoomControls = options.getBoolean("enableZoom")
                displayZoomControls = false
                javaScriptCanOpenWindowsAutomatically = options.getBoolean("allowPopups")
                if (!options.isNull("userAgent")) userAgentString = options.getString("userAgent")
            }
            if (js && trusted.isNotEmpty()) {
                check(WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
                    "Message listeners unavailable"
                }
                WebViewCompat.addWebMessageListener(web, "mauiNative", trusted) {
                    _,
                    message,
                    _,
                    main,
                    _ ->
                    if (main) {
                        val raw = message.data
                        if (raw != null && raw.length <= 1048576) {
                            val value = runCatching { JSONObject(raw) }.getOrNull()
                            if (
                                value != null &&
                                    value.optString("kind") in listOf("message", "console")
                            )
                                push(value.getString("kind"), value.opt("data"))
                        }
                    }
                }
            }
            if (js) replaceScripts(start, options.getString("end"))
            web.webViewClient =
                object : WebViewClient() {
                    override fun shouldInterceptRequest(
                        view: WebView,
                        request: WebResourceRequest,
                    ): WebResourceResponse? {
                        val url = request.url.toString()
                        if (blocked.any { url.startsWith(it) })
                            return WebResourceResponse(
                                "text/plain",
                                "utf-8",
                                403,
                                "Blocked",
                                emptyMap(),
                                byteArrayOf().inputStream(),
                            )
                        val res =
                            resolve(request)
                                ?: return if (custom(request.url))
                                    WebResourceResponse(
                                        "text/plain",
                                        "utf-8",
                                        404,
                                        "Not found",
                                        emptyMap(),
                                        byteArrayOf().inputStream(),
                                    )
                                else null
                        return WebResourceResponse(
                            res.getString("mime"),
                            null,
                            Base64.decode(res.getString("body"), Base64.DEFAULT).inputStream(),
                        )
                    }

                    override fun shouldOverrideUrlLoading(
                        view: WebView,
                        request: WebResourceRequest,
                    ): Boolean {
                        if (!request.isForMainFrame) return false
                        val permit = allowed(request.url)
                        push(if (permit) "navigation" else "blocked", request.url.toString())
                        return !permit
                    }

                    override fun onPageStarted(view: WebView, url: String, icon: Bitmap?) {
                        cancelDecisions()
                        push("started", url)
                    }

                    override fun onPageFinished(view: WebView, url: String) {
                        val end = options.getString("end")
                        if (web.settings.javaScriptEnabled && end.isNotBlank())
                            view.evaluateJavascript(end, null)
                        push("finished", url)
                    }

                    override fun onReceivedError(
                        view: WebView,
                        request: WebResourceRequest,
                        error: WebResourceError,
                    ) {
                        if (request.isForMainFrame) push("error", error.description.toString())
                    }

                    override fun onReceivedHttpError(
                        view: WebView,
                        request: WebResourceRequest,
                        response: WebResourceResponse,
                    ) {
                        if (request.isForMainFrame) push("httpError", response.statusCode)
                    }
                }
            web.webChromeClient =
                object : WebChromeClient() {
                    override fun onCloseWindow(window: WebView) {
                        push("closeRequested", true)
                    }

                    override fun onShowCustomView(view: View, callback: CustomViewCallback) {
                        if (custom != null) {
                            callback.onCustomViewHidden()
                            return
                        }
                        custom = view
                        fullscreen = callback
                        activity.addContentView(view, FrameLayout.LayoutParams(-1, -1))
                        push("fullscreen", true)
                    }

                    override fun onHideCustomView() {
                        exitFullscreen()
                    }

                    override fun onJsAlert(
                        view: WebView,
                        url: String,
                        message: String,
                        result: JsResult,
                    ): Boolean = dialog("alert", url, message, null, result)

                    override fun onJsConfirm(
                        view: WebView,
                        url: String,
                        message: String,
                        result: JsResult,
                    ): Boolean = dialog("confirm", url, message, null, result)

                    override fun onJsPrompt(
                        view: WebView,
                        url: String,
                        message: String,
                        defaultValue: String?,
                        result: JsPromptResult,
                    ): Boolean = dialog("prompt", url, message, defaultValue, result)

                    private fun dialog(
                        kind: String,
                        url: String,
                        message: String,
                        initial: String?,
                        result: JsResult,
                    ): Boolean {
                        if (!options.getBoolean("interceptDialogs")) return false
                        request(
                            "dialog",
                            JSONObject()
                                .put("type", kind)
                                .put("message", message)
                                .put("origin", url)
                                .put("default", initial),
                        ) { value ->
                            if (result is JsPromptResult && value is String) result.confirm(value)
                            else if (value == true && result !is JsPromptResult) result.confirm()
                            else result.cancel()
                        }
                        return true
                    }

                    override fun onPermissionRequest(request: PermissionRequest) {
                        val source = request.origin.toString().trimEnd('/')
                        val items = request.resources
                        val allowed =
                            setOf(
                                PermissionRequest.RESOURCE_VIDEO_CAPTURE,
                                PermissionRequest.RESOURCE_AUDIO_CAPTURE,
                            )
                        if (
                            !options.getBoolean("requestPermissions") ||
                                source !in trusted ||
                                capture != null ||
                                !items.all { it in allowed }
                        ) {
                            request.deny()
                            return
                        }
                        capture = request
                        val devices =
                            items.map {
                                if (it == PermissionRequest.RESOURCE_VIDEO_CAPTURE) "camera"
                                else "microphone"
                            }
                        this@Browser.request(
                            "permission",
                            JSONObject().put("origin", source).put("resources", JSONArray(devices)),
                        ) { answer ->
                            if (capture === request) {
                                capture = null
                                if (answer == true) request.grant(items) else request.deny()
                            }
                        }
                    }

                    override fun onPermissionRequestCanceled(request: PermissionRequest) {
                        if (capture === request) capture = null
                    }

                    override fun onProgressChanged(view: WebView, n: Int) {
                        push("progress", n / 100.0)
                    }

                    override fun onReceivedTitle(view: WebView, title: String?) {
                        push("title", title)
                    }

                    override fun onShowFileChooser(
                        view: WebView,
                        callback: ValueCallback<Array<Uri>>,
                        params: FileChooserParams,
                    ): Boolean {
                        if (picker != null) return false
                        if (options.getBoolean("interceptFiles")) {
                            val multiple = params.mode == FileChooserParams.MODE_OPEN_MULTIPLE
                            request(
                                "fileChooser",
                                JSONObject()
                                    .put("accept", JSONArray(params.acceptTypes.toList()))
                                    .put("multiple", multiple)
                                    .put("capture", params.isCaptureEnabled),
                            ) { answer ->
                                val uris =
                                    (answer as? JSONArray)
                                        ?.strings()
                                        ?.map { Uri.parse(it) }
                                        ?.filter { it.scheme == "content" }
                                        .orEmpty()
                                callback.onReceiveValue(
                                    if (uris.isEmpty() || (!multiple && uris.size > 1)) null
                                    else uris.toTypedArray()
                                )
                            }
                            return true
                        }
                        picker = callback
                        try {
                            MauiPluginHost.launch(params.createIntent()) { status, data ->
                                picker?.onReceiveValue(FileChooserParams.parseResult(status, data))
                                picker = null
                            }
                        } catch (e: Exception) {
                            picker = null
                            return false
                        }
                        return true
                    }
                }
            web.setOnScrollChangeListener { _, x, y, _, _ ->
                val scale = web.resources.displayMetrics.density
                push("scroll", JSONObject().put("x", x / scale).put("y", y / scale))
            }
            web.setDownloadListener { url, _, _, _, _ -> push("download", url) }
            color(options.getJSONArray("background"))
            web.visibility = View.INVISIBLE
            activity.addContentView(web, FrameLayout.LayoutParams(1, 1))
        }

        init {
            try {
                configure()
            } catch (error: Exception) {
                destroy()
                throw error
            }
        }

        fun run(r: JSONObject, done: (Any?, String?) -> Unit) {
            val op = r.getString("op")
            val cookies = CookieManager.getInstance()
            when (op) {
                "resource" -> {
                    val pending =
                        active.remove(r.getString("token")) ?: error("Resource request expired")
                    pending.complete(r.optJSONObject("value"))
                }
                "javascript" -> web.settings.javaScriptEnabled = r.getBoolean("enabled")
                "popups" ->
                    web.settings.javaScriptCanOpenWindowsAutomatically = r.getBoolean("enabled")
                "answer" -> {
                    val reply = decisions.remove(r.getString("token")) ?: error("Request expired")
                    reply(r.opt("value"))
                }
                "exitFullscreen" -> exitFullscreen()
                "contextMenu" -> contextMenu = r.getBoolean("enabled")
                "muted" -> {
                    check(WebViewFeature.isFeatureSupported(WebViewFeature.MUTE_AUDIO)) {
                        "Audio mute unavailable"
                    }
                    WebViewCompat.setAudioMuted(web, r.getBoolean("enabled"))
                }
                "scrollbars" -> {
                    web.isHorizontalScrollBarEnabled = r.getBoolean("horizontal")
                    web.isVerticalScrollBarEnabled = r.getBoolean("vertical")
                }
                "enableZoom" -> web.settings.builtInZoomControls = r.getBoolean("enabled")
                "userAgent" -> web.settings.userAgentString = r.opt("value") as? String
                "background" -> color(r.getJSONArray("background"))
                "mediaGesture" ->
                    web.settings.mediaPlaybackRequiresUserGesture = r.getBoolean("enabled")
                "overscroll" -> web.overScrollMode = r.getInt("mode")
                "clearHistory" -> web.clearHistory()
                "saveState" -> {
                    check(states.size < 16)
                    val state = Bundle()
                    check(web.saveState(state) != null) { "Navigation state unavailable" }
                    states[r.getInt("token")] = state
                }
                "restoreState" -> {
                    val state = states[r.getInt("token")] ?: error("Snapshot expired")
                    cancelDecisions()
                    check(web.restoreState(state) != null) { "Restore failed" }
                }
                "forgetState" -> states.remove(r.getInt("token"))
                "print" -> {
                    val name = r.getString("name")
                    activity
                        .getSystemService(PrintManager::class.java)
                        .print(name, web.createPrintDocumentAdapter(name), null)
                }
                "archive" -> {
                    val file = File(activity.cacheDir, "maui-" + UUID.randomUUID() + ".mht")
                    web.saveWebArchive(file.absolutePath, false) { result ->
                        if (result == null) {
                            file.delete()
                            done(null, "Could not save archive")
                        } else
                            export(done) {
                                try {
                                    file.readBytes()
                                } finally {
                                    file.delete()
                                }
                            }
                    }
                    return
                }
                "screenshot",
                "pdf" -> {
                    val w = web.width
                    val h = web.height
                    require(w > 0 && h > 0 && w.toLong() * h <= 16777216) {
                        "Invalid or oversized viewport"
                    }
                    if (op == "screenshot") {
                        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                        web.draw(Canvas(bmp))
                        export(done) {
                            try {
                                val bytes = ByteArrayOutputStream()
                                check(bmp.compress(Bitmap.CompressFormat.PNG, 100, bytes))
                                bytes.toByteArray()
                            } finally {
                                bmp.recycle()
                            }
                        }
                    } else {
                        val pdf = PdfDocument()
                        val page = pdf.startPage(PdfDocument.PageInfo.Builder(w, h, 1).create())
                        web.draw(page.canvas)
                        pdf.finishPage(page)
                        export(done) {
                            try {
                                val bytes = ByteArrayOutputStream()
                                pdf.writeTo(bytes)
                                bytes.toByteArray()
                            } finally {
                                pdf.close()
                            }
                        }
                    }
                    return
                }
                "scripts" -> replaceScripts(r.getString("start"), r.getString("end"))
                "event" -> {
                    if (events.isEmpty()) pending.addLast(done)
                    else done(events.removeFirst(), null)
                    return
                }
                "viewport" -> {
                    val w = r.getInt("width")
                    val h = r.getInt("height")
                    web.visibility = View.INVISIBLE
                    web.layoutParams = FrameLayout.LayoutParams(w, h)
                    web.measure(
                        View.MeasureSpec.makeMeasureSpec(w, View.MeasureSpec.EXACTLY),
                        View.MeasureSpec.makeMeasureSpec(h, View.MeasureSpec.EXACTLY),
                    )
                    web.layout(0, 0, w, h)
                }
                "place" -> {
                    val rect = r.getJSONArray("rect")
                    fun px(n: Int) = (rect.getDouble(n) * rect.getDouble(4)).toInt()
                    web.layoutParams =
                        FrameLayout.LayoutParams(px(2), px(3)).apply {
                            leftMargin = px(0)
                            topMargin = px(1)
                        }
                    val clip = r.optJSONArray("clip")
                    if (clip != null) {
                        fun local(i: Int) = (clip.getDouble(i) * rect.getDouble(4)).toInt()
                        web.clipBounds = android.graphics.Rect(local(0), local(1), local(0)+local(2), local(1)+local(3))
                    } else web.clipBounds = null
                    web.translationZ = r.optInt("layer", 0).toFloat()
                    if (r.optBoolean("focused") && !web.hasFocus()) web.requestFocus()
                    if (px(2) == 0 || px(3) == 0) web.clearFocus()
                    web.visibility = if (px(2) > 0 && px(3) > 0) View.VISIBLE else View.INVISIBLE
                }
                "load" -> {
                    val headers = r.getJSONObject("headers")
                    val url = r.getString("url")
                    if (!r.isNull("body")) {
                        require(headers.length() == 0) {
                            "Android POST cannot include custom headers"
                        }
                        web.postUrl(url, r.get("body") as ByteArray)
                    } else
                        web.loadUrl(
                            url,
                            headers.keys().asSequence().associateWith { headers.getString(it) },
                        )
                }
                "html" ->
                    web.loadDataWithBaseURL(
                        r.opt("base") as? String,
                        r.getString("html"),
                        "text/html",
                        "UTF-8",
                        null,
                    )
                "eval" -> {
                    web.evaluateJavascript(r.getString("source")) { raw ->
                        try {
                            done(
                                if (raw == null || raw == "null") null
                                else JSONTokener(raw).nextValue(),
                                null,
                            )
                        } catch (e: Exception) {
                            done(null, MauiPluginHost.failure(e))
                        }
                    }
                    return
                }
                "url" -> {
                    done(web.url, null)
                    return
                }
                "title" -> {
                    done(web.title, null)
                    return
                }
                "stop" -> web.stopLoading()
                "back" -> web.goBack()
                "forward" -> web.goForward()
                "reload" -> web.reload()
                "history",
                "go" -> {
                    val history = web.copyBackForwardList()
                    if (op == "history") {
                        val entries = JSONArray()
                        for (i in 0 until history.size) entries.put(history.getItemAtIndex(i).url)
                        done(
                            JSONObject()
                                .put("entries", entries)
                                .put("current", history.currentIndex),
                            null,
                        )
                        return
                    }
                    val index = r.getInt("index")
                    require(index in 0 until history.size)
                    web.goBackOrForward(index - history.currentIndex)
                }
                "zoom" -> {
                    val next = r.getDouble("factor").toFloat()
                    web.zoomBy(next / zoom)
                    zoom = next
                }
                "clearCache" -> web.clearCache(true)
                "clearData" -> {
                    web.clearCache(true)
                    WebStorage.getInstance().deleteAllData()
                    cookies.removeAllCookies { done(null, null) }
                    return
                }
                "cookies" -> {
                    val url = r.getString("url")
                    val data = JSONArray()
                    for (pair in cookies.getCookie(url)?.split(";").orEmpty()) {
                        val parts = pair.trim().split("=", limit = 2)
                        if (parts.size == 2)
                            data.put(
                                JSONObject()
                                    .put("name", parts[0])
                                    .put("value", parts[1])
                                    .put("domain", Uri.parse(url).host)
                                    .put("path", "/")
                            )
                    }
                    done(data, null)
                    return
                }
                "setCookie",
                "deleteCookie" -> {
                    val c = r.getJSONObject("cookie")
                    var value =
                        c.getString("name") +
                            "=" +
                            c.getString("value") +
                            "; Path=" +
                            c.getString("path") +
                            "; Domain=" +
                            c.getString("domain")
                    if (c.getBoolean("secure")) value += "; Secure"
                    if (c.getBoolean("httpOnly")) value += "; HttpOnly"
                    if (op == "deleteCookie") value += "; Max-Age=0"
                    cookies.setCookie(r.getString("url"), value) { ok ->
                        done(null, if (ok) null else "Cookie rejected")
                    }
                    return
                }
                else -> error("Unknown web operation")
            }
            done(null, null)
        }
    }
}
