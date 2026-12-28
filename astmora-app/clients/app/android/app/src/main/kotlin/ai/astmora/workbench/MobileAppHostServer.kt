package ai.astmora.workbench

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toArgb
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.net.URLEncoder
import java.nio.charset.StandardCharsets
import java.util.Locale
import java.util.concurrent.Executors

/**
 * Local loopback HTTP host (`127.0.0.1:<ephemeral>`) inside the Android app that
 * lets native Chrome Custom Tabs run ANY Astmora Workbench App (HTTP Service,
 * HTML Sandbox, or Native ESM Module) directly on the phone over the active
 * Mesh / failover connection with automatic auth token forwarding and zero
 * embedded browser engine dependencies.
 */
internal object MobileAppHostServer {
    private val lock = Any()
    private val json = Json { ignoreUnknownKeys = true; isLenient = true }
    private val pool = Executors.newCachedThreadPool()

    @Volatile
    private var serverSocket: ServerSocket? = null

    @Volatile
    private var boundPort: Int = 0

    @Volatile
    private var activeThemeCss: String = ""

    @Volatile
    private var activeThemeMode: String = "dark"

    @Volatile
    private var activeThemeVarsJson: String = "{}"

    @Volatile
    var onChatAction: ((String) -> Unit)? = null

    fun ensureStarted(colors: WorkbenchColors): Int {
        updateTheme(colors)
        val existing = boundPort
        if (existing > 0 && serverSocket?.isClosed == false) return existing
        synchronized(lock) {
            if (boundPort > 0 && serverSocket?.isClosed == false) return boundPort
            val ss = ServerSocket(0, 64, InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1)))
            serverSocket = ss
            boundPort = ss.localPort
            val acceptThread = Thread({
                while (!ss.isClosed) {
                    val client = runCatching { ss.accept() }.getOrNull() ?: break
                    pool.execute { handleConnection(client) }
                }
            }, "astmora-mobile-app-host")
            acceptThread.isDaemon = true
            acceptThread.start()
            return boundPort
        }
    }

    fun updateTheme(colors: WorkbenchColors) {
        val isLight = colors.background.luminance() > 0.5f
        activeThemeMode = if (isLight) "light" else "dark"
        val vars = linkedMapOf(
            "--astmora-bg" to colors.background.toHexCss(),
            "--astmora-fg" to colors.foreground.toHexCss(),
            "--astmora-panel" to colors.muted.toHexCss(),
            "--astmora-card" to colors.card.toHexCss(),
            "--astmora-card-fg" to colors.foreground.toHexCss(),
            "--astmora-muted" to colors.muted.toHexCss(),
            "--astmora-muted-fg" to colors.mutedForeground.toHexCss(),
            "--astmora-accent" to colors.accent.toHexCss(),
            "--astmora-accent-fg" to colors.foreground.toHexCss(),
            "--astmora-brand" to colors.brand.toHexCss(),
            "--astmora-brand-bright" to colors.brandBright.toHexCss(),
            "--astmora-border" to colors.border.toHexCss(),
            "--astmora-border-accent" to colors.borderAccent.toHexCss(),
            "--astmora-destructive" to colors.destructive.toHexCss(),
            "--astmora-code-bg" to colors.codeBg.toHexCss(),
            "--astmora-status-online" to colors.statusOnline.toHexCss(),
            "--astmora-status-running" to colors.statusRunning.toHexCss(),
            "--astmora-status-warning" to colors.statusWarning.toHexCss(),
            "--astmora-radius" to "0.75rem",
        )
        val cssLines = vars.entries.joinToString("\n") { (k, v) -> "  $k: $v;" }
        activeThemeCss = ":root {\n  color-scheme: $activeThemeMode;\n$cssLines\n}\n"
        activeThemeVarsJson = buildString {
            append("{")
            vars.entries.forEachIndexed { idx, (k, v) ->
                if (idx > 0) append(",")
                append("\"").append(k).append("\":\"").append(v).append("\"")
            }
            append("}")
        }
    }

    fun buildLaunchUrl(app: MobileWorkbenchApp, colors: WorkbenchColors): String {
        val port = ensureStarted(colors)
        val base = "http://127.0.0.1:$port"
        val encId = URLEncoder.encode(app.id, "UTF-8")
        val encTitle = URLEncoder.encode(app.name, "UTF-8")
        return when {
            app.navUrl.startsWith("/api/plugins/", ignoreCase = true) -> {
                "$base${app.navUrl}"
            }
            app.navUrl.startsWith("http://", ignoreCase = true) ||
                app.navUrl.startsWith("https://", ignoreCase = true) -> {
                app.navUrl
            }
            app.uiModule.isNotBlank() -> {
                "$base/__app__/module/$encId?title=$encTitle"
            }
            app.htmlEntry.isNotBlank() || app.hasUi -> {
                "$base/__app__/html/$encId?title=$encTitle"
            }
            app.hasManagedRuntime -> {
                "$base/api/plugins/$encId/app/"
            }
            else -> ""
        }
    }

    fun openInCustomTab(
        context: Context,
        url: String,
        toolbarColor: Color,
    ) {
        if (url.isBlank()) {
            Toast.makeText(context, "该应用暂无可打开的可视化界面", Toast.LENGTH_SHORT).show()
            return
        }
        runCatching {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                val extras = Bundle().apply {
                    putBinder("android.support.customtabs.extra.SESSION", null)
                    putInt("android.support.customtabs.extra.TOOLBAR_COLOR", toolbarColor.toArgb())
                    putInt("android.support.customtabs.extra.TITLE_VISIBILITY", 1)
                    putBoolean("android.support.customtabs.extra.ENABLE_URLBAR_HIDING", true)
                    putBoolean("android.support.customtabs.extra.SHARE_MENU_ITEM", false)
                }
                putExtras(extras)
                if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
        }.onFailure {
            runCatching {
                val fallback = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                    if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(fallback)
            }.onFailure {
                Toast.makeText(context, "无法打开应用：$url", Toast.LENGTH_SHORT).show()
            }
        }
    }

    private fun handleConnection(socket: Socket) {
        socket.use { sock ->
            sock.soTimeout = 30_000
            val input = BufferedInputStream(sock.getInputStream())
            val output = sock.getOutputStream()
            val req = readHttpRequest(input) ?: return
            try {
                dispatch(req, sock, output)
            } catch (err: Exception) {
                val msg = (err.message ?: "本地应用代理错误").escapeHtml()
                val html = """<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${activeThemeCss}body{margin:0;padding:24px;font-family:-apple-system,sans-serif;background:var(--astmora-bg);color:var(--astmora-fg);}.box{padding:16px;border-radius:14px;background:var(--astmora-card);border:1px solid var(--astmora-border);line-height:1.6;}</style></head><body><div class="box"><h3>应用加载失败</h3><p>$msg</p></div></body></html>"""
                writeResponse(output, 502, "text/html; charset=utf-8", html.toByteArray(StandardCharsets.UTF_8))
            }
        }
    }

    private data class IncomingRequest(
        val method: String,
        val target: String,
        val headers: Map<String, String>,
        val body: ByteArray,
    )

    private fun readHttpRequest(input: BufferedInputStream): IncomingRequest? {
        val headerBytes = ByteArrayOutputStream()
        var prev1 = -1
        var prev2 = -1
        var prev3 = -1
        while (headerBytes.size() < 65_536) {
            val b = input.read()
            if (b < 0) return null
            headerBytes.write(b)
            if (prev3 == '\r'.code && prev2 == '\n'.code && prev1 == '\r'.code && b == '\n'.code) {
                break
            }
            prev3 = prev2
            prev2 = prev1
            prev1 = b
        }
        val headerStr = headerBytes.toString(StandardCharsets.ISO_8859_1.name())
        val lines = headerStr.split("\r\n")
        if (lines.isEmpty()) return null
        val firstParts = lines[0].split(" ")
        if (firstParts.size < 2) return null
        val method = firstParts[0].trim().uppercase(Locale.ROOT)
        val target = firstParts[1].trim()
        val headers = LinkedHashMap<String, String>()
        for (i in 1 until lines.size) {
            val line = lines[i]
            if (line.isEmpty()) break
            val colon = line.indexOf(':')
            if (colon > 0) {
                headers[line.substring(0, colon).trim().lowercase(Locale.ROOT)] =
                    line.substring(colon + 1).trim()
            }
        }
        val contentLength = headers["content-length"]?.toIntOrNull()?.coerceIn(0, 32 * 1024 * 1024) ?: 0
        val body = if (contentLength > 0) readExact(input, contentLength) else ByteArray(0)
        return IncomingRequest(method, target, headers, body)
    }

    private fun readExact(input: InputStream, count: Int): ByteArray {
        val out = ByteArray(count)
        var off = 0
        while (off < count) {
            val n = input.read(out, off, count - off)
            if (n <= 0) break
            off += n
        }
        return if (off == count) out else out.copyOf(off)
    }

    private fun dispatch(req: IncomingRequest, sock: Socket, output: OutputStream) {
        if (req.method == "OPTIONS") {
            writeResponse(output, 204, "text/plain", ByteArray(0))
            return
        }
        val pathOnly = req.target.substringBefore('?')
        val queryStr = req.target.substringAfter('?', "")
        val queryParams = parseQuery(queryStr)

        when {
            pathOnly.startsWith("/__app__/module/") -> {
                val id = decodeSeg(pathOnly.removePrefix("/__app__/module/"))
                val title = queryParams["title"].orEmpty().ifBlank { id }
                serveModuleRunner(id, title, output)
            }
            pathOnly.startsWith("/__app_mod__/") -> {
                val id = decodeSeg(pathOnly.removePrefix("/__app_mod__/"))
                serveModuleCode(id, output)
            }
            pathOnly.startsWith("/__app__/html/") -> {
                val id = decodeSeg(pathOnly.removePrefix("/__app__/html/"))
                val title = queryParams["title"].orEmpty().ifBlank { id }
                serveHtmlRunner(id, title, output)
            }
            pathOnly == "/__app__/chat-bridge" && req.method == "POST" -> {
                val raw = req.body.toString(StandardCharsets.UTF_8)
                val obj = runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull()
                val text = (obj?.get("text") as? JsonPrimitive)?.contentOrNull.orEmpty().trim()
                if (text.isNotBlank()) {
                    onChatAction?.invoke(text)
                }
                writeResponse(output, 200, "application/json; charset=utf-8", """{"ok":true}""".toByteArray(StandardCharsets.UTF_8))
            }
            else -> {
                val acceptHeader = req.headers["accept"].orEmpty().ifBlank { "*/*" }
                val wantsSse = acceptHeader.contains("text/event-stream", ignoreCase = true) ||
                    pathOnly.endsWith("/events")
                val readTimeout = when {
                    wantsSse -> 0L
                    pathOnly.endsWith("/rpc") || pathOnly.endsWith("/net/fetch") -> 90_000L
                    else -> 30_000L
                }
                WorkbenchApi.proxyHttpStream(
                    method = req.method,
                    pathAndQuery = req.target,
                    contentType = req.headers["content-type"].orEmpty(),
                    bodyBytes = if (req.body.isNotEmpty()) req.body else null,
                    accept = acceptHeader,
                    readTimeoutMs = readTimeout,
                ) { status, respContentType, location, isHead, bodyStream ->
                    if (!isHead && respContentType.contains("text/event-stream", ignoreCase = true)) {
                        runCatching { sock.soTimeout = 0 }
                        writeSseHeaders(output, status, respContentType)
                        val buf = ByteArray(4096)
                        runCatching {
                            while (true) {
                                val n = bodyStream.read(buf)
                                if (n < 0) break
                                if (n > 0) {
                                    output.write(buf, 0, n)
                                    output.flush()
                                }
                            }
                        }
                    } else {
                        val bytes = if (isHead) ByteArray(0) else bodyStream.readBytes()
                        val extraHeaders = if (location.isNotBlank()) {
                            mapOf("Location" to location)
                        } else {
                            emptyMap()
                        }
                        writeResponse(output, status, respContentType, bytes, extraHeaders)
                    }
                }
            }
        }
    }

    private fun serveModuleCode(pluginId: String, output: OutputStream) {
        val encId = URLEncoder.encode(pluginId, "UTF-8")
        val (status, raw) = WorkbenchApi.request("/api/plugins/$encId/module")
        if (status !in 200..299) {
            writeResponse(output, status, "text/plain; charset=utf-8", raw.toByteArray(StandardCharsets.UTF_8))
            return
        }
        val obj = runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull()
        val code = (obj?.get("code") as? JsonPrimitive)?.contentOrNull.orEmpty()
        writeResponse(output, 200, "application/javascript; charset=utf-8", code.toByteArray(StandardCharsets.UTF_8))
    }

    private fun serveModuleRunner(pluginId: String, title: String, output: OutputStream) {
        val encId = URLEncoder.encode(pluginId, "UTF-8")
        val (status, raw) = WorkbenchApi.request("/api/plugins/$encId/module")
        if (status !in 200..299) {
            // Fallback to HTML sandbox if module not present
            serveHtmlRunner(pluginId, title, output)
            return
        }
        val obj = runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())
        val css = (obj["css"] as? JsonPrimitive)?.contentOrNull.orEmpty()
        val version = (obj["version"] as? JsonPrimitive)?.contentOrNull.orEmpty().ifBlank { "1.0.0" }
        val entry = (obj["entry"] as? JsonPrimitive)?.contentOrNull.orEmpty().ifBlank { "ui/entry.mjs" }
        val scopes = (obj["bridge_scopes"] as? JsonArray).orEmpty()
            .mapNotNull { (it as? JsonPrimitive)?.contentOrNull }
        val scopesJson = scopes.joinToString(",", "[", "]") { "\"${it.escapeJs()}\"" }
        val safeTitle = title.escapeHtml()
        val darkClass = if (activeThemeMode == "dark") "dark" else ""

        val html = """<!doctype html>
<html lang="zh-CN" class="$darkClass" data-theme="$activeThemeMode">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0, viewport-fit=cover" />
  <title>$safeTitle</title>
  <style id="astmora-theme-vars">
$activeThemeCss
* { box-sizing: border-box; }
html, body {
  margin: 0; padding: 0; width: 100%; min-height: 100%;
  background: var(--astmora-bg); color: var(--astmora-fg);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  -webkit-font-smoothing: antialiased;
}
#app { display: flex; flex-direction: column; min-height: 100dvh; width: 100%; }
#astmora-toast {
  position: fixed; left: 50%; bottom: 24px; transform: translateX(-50%);
  z-index: 99999; padding: 10px 16px; border-radius: 999px;
  background: var(--astmora-card); color: var(--astmora-fg);
  border: 1px solid var(--astmora-border-accent); font-size: 13px;
  box-shadow: 0 8px 24px rgba(0,0,0,0.32); display: none; max-width: 88vw;
}
/* Responsive mobile adaptation for wide desktop-first bento plugin layouts */
@media (max-width: 760px) {
  .p-mijia-home-shell, .p-mijia-home-stage { flex-direction: column !important; height: auto !important; overflow: visible !important; }
  .p-mijia-home-rail { width: 100% !important; min-width: 0 !important; border-right: 0 !important; border-bottom: 1px solid var(--astmora-border) !important; }
  .p-mijia-home-grid { grid-template-columns: 1fr !important; }
}
  </style>
  <style id="astmora-plugin-css">$css</style>
</head>
<body>
  <div id="app"></div>
  <div id="astmora-toast"></div>
  <script type="module">
${buildDirectSdkScript(pluginId, title, version, entry, scopesJson, moduleRunner = true)}
    const root = document.getElementById('app');
    try {
      const mod = await import('/__app_mod__/$encId');
      const mountFn = typeof mod.mount === 'function' ? mod.mount : (typeof mod.default === 'function' ? mod.default : null);
      if (!mountFn) throw new Error('插件模块未导出 mount 函数');
      await mountFn(root, window.astmora);
    } catch (err) {
      root.innerHTML = '<div style="padding:20px;color:var(--astmora-destructive)">应用启动失败：' + String(err && err.message ? err.message : err) + '</div>';
    }
  </script>
</body>
</html>"""
        writeResponse(output, 200, "text/html; charset=utf-8", html.toByteArray(StandardCharsets.UTF_8))
    }

    private fun serveHtmlRunner(pluginId: String, title: String, output: OutputStream) {
        val encId = URLEncoder.encode(pluginId, "UTF-8")
        val (status, raw) = WorkbenchApi.request("/api/plugins/$encId/ui")
        if (status !in 200..299) {
            // Fallback to proxied /api/plugins/{id}/app/
            writeResponse(
                output,
                302,
                "text/plain",
                ByteArray(0),
                mapOf("Location" to "/api/plugins/$encId/app/"),
            )
            return
        }
        val obj = runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())
        val rawHtml = (obj["html"] as? JsonPrimitive)?.contentOrNull.orEmpty()
        val entry = (obj["entry"] as? JsonPrimitive)?.contentOrNull.orEmpty().ifBlank { "ui/index.html" }
        val scopes = (obj["bridge_scopes"] as? JsonArray).orEmpty()
            .mapNotNull { (it as? JsonPrimitive)?.contentOrNull }
        val scopesJson = scopes.joinToString(",", "[", "]") { "\"${it.escapeJs()}\"" }
        val darkClass = if (activeThemeMode == "dark") "dark" else ""

        val inject = """
<style id="astmora-theme-vars">
$activeThemeCss
#astmora-toast {
  position: fixed; left: 50%; bottom: 24px; transform: translateX(-50%);
  z-index: 99999; padding: 10px 16px; border-radius: 999px;
  background: var(--astmora-card); color: var(--astmora-fg);
  border: 1px solid var(--astmora-border-accent); font-size: 13px;
  box-shadow: 0 8px 24px rgba(0,0,0,0.32); display: none; max-width: 88vw;
}
</style>
<script id="astmora-mobile-bridge">
(function() {
  var r = document.documentElement;
  if (r) {
    if ("$darkClass") r.classList.add("dark");
    r.dataset.theme = "$activeThemeMode";
    r.style.colorScheme = "$activeThemeMode";
  }
${buildDirectSdkScript(pluginId, title, "1.0.0", entry, scopesJson, moduleRunner = false)}
})();
</script>
"""
        val headRegex = Regex("<head\\b[^>]*>", RegexOption.IGNORE_CASE)
        val match = headRegex.find(rawHtml)
        val finalHtml = if (match != null) {
            val pos = match.range.last + 1
            rawHtml.substring(0, pos) + "\n" + inject + rawHtml.substring(pos)
        } else {
            "<!doctype html><html class=\"$darkClass\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">$inject</head><body>$rawHtml</body></html>"
        }
        writeResponse(output, 200, "text/html; charset=utf-8", finalHtml.toByteArray(StandardCharsets.UTF_8))
    }

    private fun buildDirectSdkScript(
        pluginId: String,
        title: String,
        version: String,
        entry: String,
        scopesJson: String,
        moduleRunner: Boolean,
    ): String {
        val encId = URLEncoder.encode(pluginId, "UTF-8")
        val idJs = pluginId.escapeJs()
        val titleJs = title.escapeJs()
        val verJs = version.escapeJs()
        val entryJs = entry.escapeJs()
        return """
  var PID = "$idJs";
  var ENC_ID = "$encId";
  var THEME_SNAP = { mode: "$activeThemeMode", theme: "$activeThemeMode", vars: $activeThemeVarsJson };
  var CTX_SNAP = { surface: "page" };
  var META = { id: PID, name: "$titleJs", version: "$verJs", entry: "$entryJs", hostBase: window.location.origin, source: "android-mobile", bridgeScopes: $scopesJson };
  function showToast(msg) {
    var el = document.getElementById('astmora-toast');
    if (!el) {
      el = document.createElement('div');
      el.id = 'astmora-toast';
      document.body && document.body.appendChild(el);
    }
    if (!el) return;
    el.textContent = String(msg || '');
    el.style.display = 'block';
    clearTimeout(window.__astmoraToastTimer);
    window.__astmoraToastTimer = setTimeout(function(){ el.style.display = 'none'; }, 2800);
  }
  function encKey(k) { return String(k || '').split('/').map(encodeURIComponent).join('/'); }
  async function hostJson(url, init) {
    var opts = Object.assign({ headers: {} }, init || {});
    opts.headers = Object.assign({ 'accept': 'application/json' }, opts.headers || {});
    if (opts.body && !opts.headers['content-type']) opts.headers['content-type'] = 'application/json';
    var res = await fetch(url, opts);
    var data = await res.json().catch(function(){ return {}; });
    if (!res.ok) {
      var err = new Error((data && (data.error || data.detail)) || ('HTTP ' + res.status));
      err.status = res.status;
      throw err;
    }
    return data;
  }
  var sdk = {
    version: 2,
    app: META,
    plugin: META,
    theme: {
      mode: "$activeThemeMode",
      theme: "$activeThemeMode",
      vars: $activeThemeVarsJson,
      get: function(){ return THEME_SNAP; },
      onChange: function(){ return function(){}; }
    },
    context: { get: function(){ return CTX_SNAP; }, fetch: async function(){ return CTX_SNAP; }, onChange: function(){ return function(){}; } },
    storage: {
      list: async function(prefix) {
        var qs = prefix ? ('?prefix=' + encodeURIComponent(prefix)) : '';
        var d = await hostJson('/api/plugins/' + ENC_ID + '/data' + qs);
        return Array.isArray(d.entries) ? d.entries : [];
      },
      get: async function(key) {
        try {
          var d = await hostJson('/api/plugins/' + ENC_ID + '/data/' + encKey(key));
          return d.entry || null;
        } catch (e) { if (e && e.status === 404) return null; throw e; }
      },
      set: async function(key, value, opts) {
        var body = { value: value };
        if (typeof opts === 'number') body.expected_version = opts;
        else if (opts && typeof opts.expectedVersion === 'number') body.expected_version = opts.expectedVersion;
        else if (opts && typeof opts.expected_version === 'number') body.expected_version = opts.expected_version;
        var d = await hostJson('/api/plugins/' + ENC_ID + '/data/' + encKey(key), { method: 'PUT', body: JSON.stringify(body) });
        return d.entry;
      },
      delete: async function(key) {
        var d = await hostJson('/api/plugins/' + ENC_ID + '/data/' + encKey(key), { method: 'DELETE' });
        return Boolean(d.deleted);
      }
    },
    rpc: {
      call: async function(method, params) {
        var d = await hostJson('/api/plugins/' + ENC_ID + '/rpc', {
          method: 'POST',
          body: JSON.stringify({ method: method, params: params || {} })
        });
        if (d && d.ok === false) throw new Error(d.error || 'RPC failed');
        return d ? d.result : undefined;
      }
    },
    hostFetch: function(path, init) {
      var clean = String(path || '').replace(/^\/+/, '');
      return fetch('/api/plugins/' + ENC_ID + '/app/' + clean, init);
    },
    net: {
      fetch: async function(options) {
        var d = await hostJson('/api/plugins/' + ENC_ID + '/net/fetch', {
          method: 'POST',
          body: JSON.stringify({
            url: options && options.url,
            method: options && options.method,
            headers: options && options.headers,
            body: options && options.body,
            credential_id: options && (options.credentialId || options.credential_id),
            timeout_ms: options && (options.timeoutMs || options.timeout_ms)
          })
        });
        return d.response || d;
      }
    },
    credentials: {
      list: async function(filter) {
        var qs = new URLSearchParams();
        if (filter && filter.kind) qs.set('kind', filter.kind);
        if (filter && filter.tag) qs.set('tag', filter.tag);
        if (filter && filter.q) qs.set('q', filter.q);
        var s = qs.toString() ? ('?' + qs.toString()) : '';
        var d = await hostJson('/api/plugins/' + ENC_ID + '/credentials' + s);
        return Array.isArray(d.credentials) ? d.credentials : [];
      },
      upsert: async function(payload) {
        var d = await hostJson('/api/plugins/' + ENC_ID + '/credentials', { method: 'POST', body: JSON.stringify(payload || {}) });
        return d.credential || d;
      },
      delete: async function(id) {
        var d = await hostJson('/api/plugins/' + ENC_ID + '/credentials/' + encodeURIComponent(id), { method: 'DELETE' });
        return Boolean(d.deleted);
      }
    },
    mesh: {
      listNodes: async function() {
        var d = await hostJson('/api/plugins/' + ENC_ID + '/mesh/nodes');
        return Array.isArray(d.nodes) ? d.nodes : [];
      }
    },
    workspace: {
      listFiles: async function(path) {
        var qs = path ? ('?path=' + encodeURIComponent(path)) : '';
        return hostJson('/api/files' + qs);
      },
      readFile: async function(path) {
        return hostJson('/api/files/preview?path=' + encodeURIComponent(path || ''));
      }
    },
    agents: {
      list: async function() {
        var d = await hostJson('/api/agent');
        return Array.isArray(d) ? d : (Array.isArray(d.agents) ? d.agents : []);
      }
    },
    board: {
      get: async function(agent) {
        var s = agent ? ('?agent=' + encodeURIComponent(agent)) : '';
        return hostJson('/api/board' + s);
      }
    },
    queues: {
      list: async function() { var d = await hostJson('/api/queues'); return Array.isArray(d.jobs) ? d.jobs : []; },
      stats: async function() { return hostJson('/api/queues/stats'); },
      get: async function(id) { var d = await hostJson('/api/queues/' + encodeURIComponent(id)); return d.job || null; },
      enqueue: async function(job) { return hostJson('/api/queues', { method: 'POST', body: JSON.stringify(job || {}) }); },
      cancel: async function(id) { return hostJson('/api/queues/' + encodeURIComponent(id) + '/cancel', { method: 'POST', body: '{}' }); },
      requeue: async function(id) { return hostJson('/api/queues/' + encodeURIComponent(id) + '/requeue', { method: 'POST', body: '{}' }); },
      promote: async function(id) { return hostJson('/api/queues/' + encodeURIComponent(id) + '/promote', { method: 'POST', body: '{}' }); }
    },
    events: {
      on: function() { return function(){}; },
      emit: async function(eventType, payload) {
        await hostJson('/api/plugins/external/' + ENC_ID + '/events', {
          method: 'POST',
          body: JSON.stringify(Object.assign({ event_type: eventType }, payload || {}))
        });
      }
    },
    chat: {
      insertContext: function(t) {
        var msg = String(t || '').trim();
        if (!msg) return;
        fetch('/__app__/chat-bridge', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ text: msg }) }).catch(function(){ showToast('已发送至智能体对话'); });
      },
      send: function(t) {
        var msg = String(t || '').trim();
        if (!msg) return;
        fetch('/__app__/chat-bridge', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ text: msg }) }).catch(function(){ showToast('已发送至智能体对话'); });
      }
    },
    statusBar: { set: function(){}, clear: function(){} },
    commands: { execute: async function(){} },
    ui: {
      toast: function(msg) { showToast(msg); },
      setPageContext: function(){},
      navigate: function(){},
      openPanel: function(){},
      setStatusBar: function(){},
      clearStatusBar: function(){}
    }
  };
  window.astmora = sdk;
  ${if (moduleRunner) "" else "window.Astmora = sdk;"}
"""
    }

    private fun writeSseHeaders(
        output: OutputStream,
        status: Int,
        contentType: String,
    ) {
        val sb = StringBuilder()
        sb.append("HTTP/1.1 ").append(status).append(" OK\r\n")
        sb.append("Content-Type: ").append(contentType.ifBlank { "text/event-stream; charset=utf-8" }).append("\r\n")
        sb.append("Cache-Control: no-cache, no-store\r\n")
        sb.append("X-Accel-Buffering: no\r\n")
        sb.append("Access-Control-Allow-Origin: *\r\n")
        sb.append("Connection: close\r\n\r\n")
        output.write(sb.toString().toByteArray(StandardCharsets.ISO_8859_1))
        output.flush()
    }

    private fun writeResponse(
        output: OutputStream,
        status: Int,
        contentType: String,
        body: ByteArray,
        extraHeaders: Map<String, String> = emptyMap(),
    ) {
        val reason = when (status) {
            200 -> "OK"
            201 -> "Created"
            204 -> "No Content"
            302 -> "Found"
            304 -> "Not Modified"
            400 -> "Bad Request"
            401 -> "Unauthorized"
            403 -> "Forbidden"
            404 -> "Not Found"
            502 -> "Bad Gateway"
            else -> "Status"
        }
        val sb = StringBuilder()
        sb.append("HTTP/1.1 ").append(status).append(' ').append(reason).append("\r\n")
        sb.append("Content-Type: ").append(contentType).append("\r\n")
        sb.append("Content-Length: ").append(body.size).append("\r\n")
        sb.append("Cache-Control: no-store\r\n")
        sb.append("Access-Control-Allow-Origin: *\r\n")
        sb.append("Access-Control-Allow-Headers: *\r\n")
        sb.append("Access-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS\r\n")
        extraHeaders.forEach { (k, v) -> sb.append(k).append(": ").append(v).append("\r\n") }
        sb.append("Connection: close\r\n\r\n")
        output.write(sb.toString().toByteArray(StandardCharsets.ISO_8859_1))
        if (body.isNotEmpty()) output.write(body)
        output.flush()
    }

    private fun parseQuery(q: String): Map<String, String> {
        if (q.isBlank()) return emptyMap()
        val out = LinkedHashMap<String, String>()
        q.split('&').forEach { pair ->
            val idx = pair.indexOf('=')
            if (idx > 0) {
                out[decodeSeg(pair.substring(0, idx))] = decodeSeg(pair.substring(idx + 1))
            }
        }
        return out
    }

    private fun decodeSeg(raw: String): String =
        runCatching { URLDecoder.decode(raw, "UTF-8") }.getOrDefault(raw)

    private fun Color.toHexCss(): String {
        val rgb = toArgb() and 0xFFFFFF
        return String.format(Locale.US, "#%06x", rgb)
    }

    private fun String.escapeHtml(): String =
        replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("\"", "&quot;")

    private fun String.escapeJs(): String =
        replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", "\\n").replace("\r", "")
}
