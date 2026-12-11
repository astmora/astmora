package ai.astmora.workbench

import android.content.Context
import androidx.compose.runtime.Immutable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

internal const val LOCAL_ROOT_DAEMON_ID = "local-phone-root"
internal const val LOCAL_ROOT_DAEMON_NAME = "本机内核 (Root)"
internal const val LOCAL_ROOT_DEFAULT_PORT = 8000

internal val LOCAL_ROOT_CTL_CANDIDATES = listOf(
    "/data/adb/modules/astmora_chroot/bin/astmora-ctl",
    "/system/bin/astmora-ctl",
)

private const val SENTINEL_NO_MODULE = "__ASTMORA_NO_MODULE__"

@Immutable
data class LocalRootServerStatus(
    val rootAvailable: Boolean = false,
    val moduleInstalled: Boolean = false,
    val rootfsReady: Boolean = false,
    val binaryReady: Boolean = false,
    val mounted: Boolean = false,
    val sdcardMounted: Boolean = false,
    val running: Boolean = false,
    val pid: Int? = null,
    val port: Int = LOCAL_ROOT_DEFAULT_PORT,
    val bind: String = "127.0.0.1:$LOCAL_ROOT_DEFAULT_PORT",
    val healthOk: Boolean = false,
    val autoStart: Boolean = true,
    val version: String = "",
    val error: String = "",
)

internal fun localRootBaseUrl(port: Int = LOCAL_ROOT_DEFAULT_PORT): String {
    val safePort = if (port in 1..65535) port else LOCAL_ROOT_DEFAULT_PORT
    return "http://127.0.0.1:$safePort"
}

private val localRootJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

internal fun parseLocalRootStatusJson(
    raw: String,
    rootAvailable: Boolean = true,
): LocalRootServerStatus {
    val trimmed = raw.trim()
    if (!rootAvailable) {
        return LocalRootServerStatus(
            rootAvailable = false,
            error = trimmed.ifBlank { "未获得 Root 授权" },
        )
    }
    if (trimmed.contains(SENTINEL_NO_MODULE)) {
        return LocalRootServerStatus(
            rootAvailable = true,
            moduleInstalled = false,
        )
    }

    val jsonSlice = extractLastJsonObject(trimmed)
    if (jsonSlice == null) {
        return LocalRootServerStatus(
            rootAvailable = true,
            moduleInstalled = false,
            error = trimmed.take(240),
        )
    }

    val obj = runCatching {
        localRootJson.parseToJsonElement(jsonSlice) as? JsonObject
    }.getOrNull() ?: return LocalRootServerStatus(
        rootAvailable = true,
        moduleInstalled = false,
        error = "状态 JSON 解析失败",
    )

    val port = obj.jsonInt("port", LOCAL_ROOT_DEFAULT_PORT).let {
        if (it in 1..65535) it else LOCAL_ROOT_DEFAULT_PORT
    }
    return LocalRootServerStatus(
        rootAvailable = true,
        moduleInstalled = obj.jsonBool("installed", true),
        rootfsReady = obj.jsonBool("rootfs_ready", false),
        binaryReady = obj.jsonBool("binary_ready", false),
        mounted = obj.jsonBool("mounted", false),
        sdcardMounted = obj.jsonBool("sdcard_mounted", false),
        running = obj.jsonBool("running", false),
        pid = obj.jsonNullableInt("pid"),
        port = port,
        bind = obj.jsonStr("bind").ifBlank { "127.0.0.1:$port" },
        healthOk = obj.jsonBool("health_ok", false),
        autoStart = obj.jsonBool("auto_start", true),
        version = obj.jsonStr("version"),
        error = obj.jsonStr("error"),
    )
}

private fun extractLastJsonObject(text: String): String? {
    val end = text.lastIndexOf('}')
    if (end < 0) return null
    var depth = 0
    var inString = false
    var escaped = false
    var candidateStart = -1
    var bestSlice: String? = null
    for (idx in text.indices) {
        val ch = text[idx]
        if (inString) {
            if (escaped) {
                escaped = false
            } else if (ch == '\\') {
                escaped = true
            } else if (ch == '"') {
                inString = false
            }
            continue
        }
        when (ch) {
            '"' -> inString = true
            '{' -> {
                if (depth == 0) candidateStart = idx
                depth += 1
            }
            '}' -> {
                if (depth > 0) {
                    depth -= 1
                    if (depth == 0 && candidateStart >= 0) {
                        bestSlice = text.substring(candidateStart, idx + 1)
                        candidateStart = -1
                    }
                }
            }
        }
    }
    return bestSlice
}

private fun JsonObject.jsonStr(key: String): String =
    (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

private fun JsonObject.jsonBool(key: String, fallback: Boolean): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback

private fun JsonObject.jsonInt(key: String, fallback: Int): Int =
    (this[key] as? JsonPrimitive)?.intOrNull ?: fallback

private fun JsonObject.jsonNullableInt(key: String): Int? =
    (this[key] as? JsonPrimitive)?.intOrNull

object LocalRootServerController {
    private data class RootExecResult(
        val exitCode: Int,
        val stdout: String,
        val stderr: String,
        val timedOut: Boolean = false,
        val rootGranted: Boolean = false,
    )

    private fun ctlLookupSnippet(): String {
        val candidates = LOCAL_ROOT_CTL_CANDIDATES.joinToString(" ")
        return """
            CTL=""
            for p in $candidates; do
              if [ -x "${'$'}p" ]; then CTL="${'$'}p"; break; fi
            done
        """.trimIndent()
    }

    private fun execWithSu(script: String, timeoutSeconds: Long): RootExecResult {
        val wrapped = "id -u 2>/dev/null; ${script.trim()}"
        val primary = runSingleCommand(arrayOf("su", "-c", wrapped), timeoutSeconds)
        if (primary.rootGranted || primary.timedOut) {
            return primary
        }
        val fallback = runSingleCommand(arrayOf("su", "0", "sh", "-c", wrapped), timeoutSeconds)
        return if (fallback.rootGranted || fallback.stdout.isNotBlank()) fallback else primary
    }

    private fun runSingleCommand(command: Array<String>, timeoutSeconds: Long): RootExecResult {
        var process: Process? = null
        return try {
            process = ProcessBuilder(*command).start()
            val outBuf = ByteArrayOutputStream()
            val errBuf = ByteArrayOutputStream()
            val outThread = drainAsync(process.inputStream, outBuf)
            val errThread = drainAsync(process.errorStream, errBuf)

            val finished = process.waitFor(timeoutSeconds, TimeUnit.SECONDS)
            if (!finished) {
                process.destroyForcibly()
                outThread.join(400)
                errThread.join(400)
                return RootExecResult(
                    exitCode = -1,
                    stdout = outBuf.toString(Charsets.UTF_8.name()),
                    stderr = errBuf.toString(Charsets.UTF_8.name()),
                    timedOut = true,
                    rootGranted = false,
                )
            }
            outThread.join(1000)
            errThread.join(1000)
            val stdout = outBuf.toString(Charsets.UTF_8.name())
            val stderr = errBuf.toString(Charsets.UTF_8.name())
            val firstLine = stdout.lineSequence().firstOrNull()?.trim().orEmpty()
            val uidZero = firstLine == "0" || stdout.contains("uid=0")
            val body = if (firstLine == "0") {
                stdout.lineSequence().drop(1).joinToString("\n")
            } else {
                stdout
            }
            RootExecResult(
                exitCode = process.exitValue(),
                stdout = body,
                stderr = stderr,
                timedOut = false,
                rootGranted = uidZero,
            )
        } catch (err: Exception) {
            RootExecResult(
                exitCode = -1,
                stdout = "",
                stderr = err.message ?: "无法调用 su",
                timedOut = false,
                rootGranted = false,
            )
        } finally {
            process?.destroy()
        }
    }

    private fun drainAsync(stream: InputStream, target: ByteArrayOutputStream): Thread =
        thread(start = true, isDaemon = true) {
            runCatching {
                val buf = ByteArray(4096)
                while (true) {
                    val read = stream.read(buf)
                    if (read <= 0) break
                    target.write(buf, 0, read)
                }
            }
        }

    suspend fun probeStatus(): LocalRootServerStatus = withContext(Dispatchers.IO) {
        val script = """
            ${ctlLookupSnippet()}
            if [ -z "${'$'}CTL" ]; then
              echo "$SENTINEL_NO_MODULE"
              exit 0
            fi
            "${'$'}CTL" status --json
        """.trimIndent()
        val res = execWithSu(script, timeoutSeconds = 8L)
        if (!res.rootGranted) {
            return@withContext LocalRootServerStatus(
                rootAvailable = false,
                error = friendlyRootError(res.stderr),
            )
        }
        parseLocalRootStatusJson(res.stdout, rootAvailable = true)
    }

    suspend fun start(): Result<LocalRootServerStatus> = runCtlStatusAction("start", timeoutSeconds = 20L)

    suspend fun stop(umount: Boolean = false): Result<LocalRootServerStatus> =
        runCtlStatusAction(if (umount) "stop --umount" else "stop", timeoutSeconds = 15L)

    suspend fun restart(): Result<LocalRootServerStatus> = runCtlStatusAction("restart", timeoutSeconds = 25L)

    suspend fun syncDns(): Result<String> = withContext(Dispatchers.IO) {
        val res = runCtlRaw("sync-dns", timeoutSeconds = 8L)
        if (!res.rootGranted) {
            return@withContext Result.failure(IllegalStateException("未获得 Root 授权"))
        }
        if (res.stdout.contains(SENTINEL_NO_MODULE)) {
            return@withContext Result.failure(IllegalStateException("未安装 astmora_chroot 模块"))
        }
        if (res.exitCode != 0) {
            val detail = (res.stderr.ifBlank { res.stdout }).trim().ifBlank { "刷新 DNS 失败" }
            return@withContext Result.failure(IllegalStateException(detail))
        }
        Result.success("DNS 已同步")
    }

    suspend fun readLogs(lines: Int = 80): Result<String> = withContext(Dispatchers.IO) {
        val safeLines = lines.coerceIn(10, 500)
        val res = runCtlRaw("logs $safeLines", timeoutSeconds = 8L)
        if (!res.rootGranted) {
            return@withContext Result.failure(IllegalStateException("未获得 Root 授权"))
        }
        if (res.stdout.contains(SENTINEL_NO_MODULE)) {
            return@withContext Result.failure(IllegalStateException("未安装 astmora_chroot 模块"))
        }
        if (res.exitCode != 0) {
            val detail = (res.stderr.ifBlank { res.stdout }).trim().ifBlank { "读取日志失败" }
            return@withContext Result.failure(IllegalStateException(detail))
        }
        Result.success(res.stdout.trim().ifBlank { "(暂无日志)" })
    }

    suspend fun bootstrapTools(): Result<String> = withContext(Dispatchers.IO) {
        val res = runCtlRaw("bootstrap-tools", timeoutSeconds = 300L)
        if (!res.rootGranted) {
            return@withContext Result.failure(IllegalStateException("未获得 Root 授权"))
        }
        if (res.timedOut) {
            return@withContext Result.failure(IllegalStateException("安装超时（请检查手机网络或 DNS）"))
        }
        if (res.stdout.contains(SENTINEL_NO_MODULE)) {
            return@withContext Result.failure(IllegalStateException("未安装 astmora_chroot 模块"))
        }
        if (res.exitCode != 0) {
            val detail = (res.stderr.ifBlank { res.stdout }).trim().takeLast(320).ifBlank { "安装基础 CLI 失败" }
            return@withContext Result.failure(IllegalStateException(detail))
        }
        Result.success("基础 CLI 工具链已安装")
    }

    /**
     * Downloads the latest `android-chroot-arm64` `astmora-server` binary from the configured
     * Astmora Release Center, verifies SHA-256, and atomically hot-swaps + restarts the local
     * KernelSU Debian chroot daemon without touching `/root/.astmora` or rootfs packages.
     */
    suspend fun upgradeBinaryFromReleases(
        context: Context,
        onStatus: (String) -> Unit = {},
    ): Result<Pair<String, LocalRootServerStatus>> = withContext(Dispatchers.IO) {
        val releasesBase = BuildConfig.RELEASES_BASE_URL.trim().trimEnd('/')
        if (releasesBase.isBlank()) {
            return@withContext Result.failure(
                IllegalStateException("未配置发布中心地址（RELEASES_BASE_URL），请通过 ADB deploy-adb.sh --binary-only 更新"),
            )
        }
        val http = OkHttpClient.Builder()
            .connectTimeout(10, TimeUnit.SECONDS)
            .readTimeout(120, TimeUnit.SECONDS)
            .build()
        val cacheFile = File(context.cacheDir, "astmora-server-arm64.update.tmp")
        suspend fun reportStatus(msg: String) {
            withContext(Dispatchers.Main.immediate) { onStatus(msg) }
        }
        try {
            reportStatus("正在查询发布中心最新内核版本…")
            val manifestUrl =
                "$releasesBase/api/v1/apps/astmora/latest?channel=stable&platform=android-chroot-arm64"
            val manifestReq = Request.Builder().url(manifestUrl).get().build()
            val (versionName, downloadUrl, expectedSha256, expectedSize) = http.newCall(manifestReq)
                .execute()
                .use { resp ->
                    val raw = resp.body?.string().orEmpty()
                    if (!resp.isSuccessful) {
                        throw IllegalStateException("查询内核版本失败 (HTTP ${resp.code})")
                    }
                    val obj = localRootJson.parseToJsonElement(raw) as? JsonObject
                        ?: throw IllegalStateException("内核版本清单解析失败")
                    val ver = obj.jsonStr("version_name").ifBlank { "latest" }
                    val dlRaw = obj.jsonStr("download_url")
                    val dlUrl = when {
                        dlRaw.startsWith("http://") || dlRaw.startsWith("https://") -> dlRaw
                        dlRaw.startsWith("/") -> "$releasesBase$dlRaw"
                        else -> throw IllegalStateException("内核下载地址无效")
                    }
                    val sha = obj.jsonStr("sha256").lowercase()
                    val size = (obj["size_bytes"] as? JsonPrimitive)?.longOrNull ?: 0L
                    Quadruple(ver, dlUrl, sha, size)
                }

            reportStatus("正在下载内核 $versionName…")
            val dlReq = Request.Builder().url(downloadUrl).get().build()
            val actualSha256 = http.newCall(dlReq).execute().use { resp ->
                if (!resp.isSuccessful) {
                    throw IllegalStateException("下载内核失败 (HTTP ${resp.code})")
                }
                val body = resp.body ?: throw IllegalStateException("下载响应体为空")
                val total = body.contentLength().takeIf { it > 0L } ?: expectedSize
                val digest = MessageDigest.getInstance("SHA-256")
                var written = 0L
                var lastPct = -1
                cacheFile.outputStream().use { out ->
                    body.byteStream().use { input ->
                        val buf = ByteArray(64 * 1024)
                        while (true) {
                            val n = input.read(buf)
                            if (n <= 0) break
                            out.write(buf, 0, n)
                            digest.update(buf, 0, n)
                            written += n
                            if (total > 0L) {
                                val pct = ((written * 100L) / total).toInt().coerceIn(0, 100)
                                if (pct != lastPct && pct % 10 == 0) {
                                    lastPct = pct
                                    reportStatus("正在下载内核 $versionName ($pct%)…")
                                }
                            }
                        }
                    }
                }
                digest.digest().joinToString("") { "%02x".format(it) }
            }

            if (expectedSha256.isNotBlank() && actualSha256 != expectedSha256) {
                throw IllegalStateException("内核文件 SHA-256 校验失败，已中止更新")
            }

            reportStatus("正在替换 chroot 内核并重启…")
            val safePath = cacheFile.absolutePath.replace("'", "'\\''")
            val script = """
                ${ctlLookupSnippet()}
                if [ -z "${'$'}CTL" ]; then
                  echo "$SENTINEL_NO_MODULE"
                  exit 0
                fi
                DST="/data/adb/astmora/rootfs/usr/local/bin/astmora-server"
                if [ ! -d "/data/adb/astmora/rootfs/usr/local/bin" ]; then
                  mkdir -p "/data/adb/astmora/rootfs/usr/local/bin"
                fi
                "${'$'}CTL" stop || true
                cp -f '$safePath' "${'$'}DST.new"
                chmod 0755 "${'$'}DST.new"
                mv -f "${'$'}DST.new" "${'$'}DST"
                "${'$'}CTL" start
                RC=${'$'}?
                "${'$'}CTL" status --json || true
                exit ${'$'}RC
            """.trimIndent()
            val res = execWithSu(script, timeoutSeconds = 40L)
            if (!res.rootGranted) {
                return@withContext Result.failure(
                    IllegalStateException(friendlyRootError(res.stderr)),
                )
            }
            if (res.timedOut) {
                return@withContext Result.failure(IllegalStateException("重启本机内核超时"))
            }
            if (res.stdout.contains(SENTINEL_NO_MODULE)) {
                return@withContext Result.failure(IllegalStateException("未检测到 KernelSU 模块 astmora_chroot"))
            }
            val parsedStatus = parseLocalRootStatusJson(res.stdout, rootAvailable = true)
            if (res.exitCode != 0) {
                val detail = (res.stderr.ifBlank { res.stdout }).trim().takeLast(320)
                    .ifBlank { "替换并重启内核失败 (exit=${res.exitCode})" }
                return@withContext Result.failure(IllegalStateException(detail))
            }
            Result.success(versionName to parsedStatus)
        } catch (t: Throwable) {
            Result.failure(t)
        } finally {
            runCatching { cacheFile.delete() }
        }
    }

    private data class Quadruple<A, B, C, D>(val first: A, val second: B, val third: C, val fourth: D)

    private suspend fun runCtlStatusAction(
        subcommand: String,
        timeoutSeconds: Long,
    ): Result<LocalRootServerStatus> = withContext(Dispatchers.IO) {
        val script = """
            ${ctlLookupSnippet()}
            if [ -z "${'$'}CTL" ]; then
              echo "$SENTINEL_NO_MODULE"
              exit 0
            fi
            "${'$'}CTL" $subcommand
            RC=${'$'}?
            "${'$'}CTL" status --json || true
            exit ${'$'}RC
        """.trimIndent()
        val res = execWithSu(script, timeoutSeconds = timeoutSeconds)
        if (!res.rootGranted) {
            return@withContext Result.failure(
                IllegalStateException(friendlyRootError(res.stderr)),
            )
        }
        if (res.timedOut) {
            return@withContext Result.failure(IllegalStateException("Root 命令执行超时"))
        }
        if (res.stdout.contains(SENTINEL_NO_MODULE)) {
            return@withContext Result.failure(IllegalStateException("未检测到 KernelSU 模块 astmora_chroot"))
        }
        val status = parseLocalRootStatusJson(res.stdout, rootAvailable = true)
        if (res.exitCode != 0) {
            val detail = (res.stderr.ifBlank { res.stdout }).trim().takeLast(320).ifBlank { "操作失败 (exit=${res.exitCode})" }
            return@withContext Result.failure(IllegalStateException(detail))
        }
        Result.success(status)
    }

    private fun runCtlRaw(subcommand: String, timeoutSeconds: Long): RootExecResult {
        val script = """
            ${ctlLookupSnippet()}
            if [ -z "${'$'}CTL" ]; then
              echo "$SENTINEL_NO_MODULE"
              exit 0
            fi
            "${'$'}CTL" $subcommand
        """.trimIndent()
        return execWithSu(script, timeoutSeconds)
    }
}

internal fun friendlyRootError(stderr: String): String {
    val trimmed = stderr.trim()
    val lower = trimmed.lowercase(java.util.Locale.ROOT)
    val looksUnrootedOrMissingSu = trimmed.isEmpty() ||
        lower.contains("cannot run program \"su\"") ||
        lower.contains("error=13") ||
        lower.contains("error=2") ||
        lower.contains("permission denied") ||
        lower.contains("no such file or directory") ||
        lower.contains("not found")
    return if (looksUnrootedOrMissingSu) {
        "设备未开启 Root 或未在 KernelSU 中授权 Astmora"
    } else {
        trimmed.take(160)
    }
}
