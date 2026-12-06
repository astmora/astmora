package ai.astmora.workbench

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.core.content.FileProvider
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.Request
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

object UpdateInstaller {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var activeJob: Job? = null

    fun install(
        context: Context,
        url: String,
        expectedSha256: String,
        expectedSize: Long,
        onProgress: (Long, Long) -> Unit,
        onSuccess: () -> Unit,
        onError: (String) -> Unit,
    ) {
        val appContext = context.applicationContext ?: context
        activeJob?.cancel()
        activeJob = scope.launch {
            try {
                val apk = downloadWithFailover(
                    context = appContext,
                    spec = url,
                    expectedSha256 = expectedSha256,
                    expectedSize = expectedSize,
                ) { received, total ->
                    withContext(Dispatchers.Main) { onProgress(received, total) }
                }
                withContext(Dispatchers.Main) {
                    openInstaller(appContext, apk)
                    onSuccess()
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                val message = error.message ?: "更新包没有下载好"
                withContext(Dispatchers.Main) { onError(message) }
            }
        }
    }

    private suspend fun downloadWithFailover(
        context: Context,
        spec: String,
        expectedSha256: String,
        expectedSize: Long,
        onProgress: suspend (Long, Long) -> Unit,
    ): File {
        val candidates = candidateDownloadUrls(context, spec)
        var lastError: Exception? = null
        for (target in candidates) {
            try {
                return download(context, target, expectedSha256, expectedSize, onProgress)
            } catch (error: IOException) {
                lastError = error
            }
        }
        throw lastError ?: IOException("更新包没有下载好")
    }

    private fun candidateDownloadUrls(context: Context, spec: String): List<String> {
        val trimmed = spec.trim()
        val endpoints = ServerEndpointStore.candidateEndpoints(context)
        val suffix = when {
            trimmed.startsWith("/") -> trimmed
            else -> {
                val matched = endpoints.firstOrNull { trimmed.startsWith(it.baseUrl) }
                    ?: ServerEndpointStore.endpoints(context).firstOrNull { trimmed.startsWith(it.baseUrl) }
                matched?.let { trimmed.removePrefix(it.baseUrl) }
            }
        }
        val urls = linkedSetOf<String>()
        if (trimmed.startsWith("http://", ignoreCase = true) ||
            trimmed.startsWith("https://", ignoreCase = true)
        ) {
            urls.add(trimmed)
        }
        if (!suffix.isNullOrBlank()) {
            val cleanSuffix = if (suffix.startsWith('/')) suffix else "/$suffix"
            endpoints.forEach { urls.add(it.baseUrl.trimEnd('/') + cleanSuffix) }
        }
        return urls.toList().ifEmpty { listOf(trimmed) }
    }

    private fun isCenterHostUrl(context: Context, spec: String): Boolean {
        val trimmed = spec.trim()
        val endpoints = ServerEndpointStore.endpoints(context) + ServerEndpointStore.candidateEndpoints(context)
        return endpoints.any { endpoint ->
            val base = endpoint.baseUrl.trimEnd('/')
            trimmed.equals(base, ignoreCase = true) ||
                trimmed.startsWith("$base/", ignoreCase = true)
        }
    }

    private suspend fun download(
        context: Context,
        spec: String,
        expectedSha256: String,
        expectedSize: Long,
        onProgress: suspend (Long, Long) -> Unit,
    ): File {
        val centerHost = isCenterHostUrl(context, spec)
        val downloadClient = (if (centerHost) WorkbenchApi.httpClient else WorkbenchApi.externalHttpClient)
            .newBuilder()
            .connectTimeout(if (centerHost) 8 else 10, TimeUnit.SECONDS)
            .readTimeout(30, TimeUnit.SECONDS)
            .build()
        val request = Request.Builder().url(spec).get().build()
        downloadClient.newCall(request).execute().use { response ->
            if (!response.isSuccessful) error("服务器返回 ${response.code}")
            val body = response.body
            val contentLength = body.contentLength()
            val total = if (contentLength > 0) contentLength else expectedSize

            val partial = File(context.cacheDir, "workbench-update.apk.part")
            val digest = MessageDigest.getInstance("SHA-256")
            var received = 0L
            var lastReportedAt = 0L
            body.byteStream().use { input ->
                FileOutputStream(partial).use { output ->
                    val buffer = ByteArray(64 * 1024)
                    while (true) {
                        val count = input.read(buffer)
                        if (count < 0) break
                        digest.update(buffer, 0, count)
                        output.write(buffer, 0, count)
                        received += count
                        val now = System.currentTimeMillis()
                        if (now - lastReportedAt >= 120 || (total > 0 && received >= total)) {
                            onProgress(received, total)
                            lastReportedAt = now
                        }
                    }
                }
            }
            onProgress(received, if (total > 0) total else received)

            val actual = digest.digest().joinToString("") { byte -> "%02x".format(byte) }
            if (expectedSha256.isNotBlank() && !actual.equals(expectedSha256, ignoreCase = true)) {
                partial.delete()
                error("更新包校验没有通过")
            }

            val apk = File(context.cacheDir, "workbench-update.apk")
            apk.delete()
            if (!partial.renameTo(apk)) error("更新包没有准备好")
            return apk
        }
    }

    private fun openInstaller(context: Context, apk: File) {
        if (!context.packageManager.canRequestPackageInstalls()) {
            val settings = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)
                .setData(Uri.parse("package:${context.packageName}"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            context.startActivity(settings)
            error("先允许安装，再点一次更新")
        }

        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apk)
        val installer = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, "application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
        context.startActivity(installer)
    }
}
