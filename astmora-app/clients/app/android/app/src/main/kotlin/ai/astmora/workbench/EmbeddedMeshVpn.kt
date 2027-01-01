package ai.astmora.workbench

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.VpnService
import android.os.Build
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.util.Log
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

internal object EmbeddedMeshNative {
    private const val TAG = "EmbeddedMeshNative"

    @Volatile
    private var loadAttempted = false

    @Volatile
    var isLoaded: Boolean = false
        private set

    @Volatile
    var loadError: String = ""
        private set

    fun ensureLoaded(): Boolean {
        if (loadAttempted) return isLoaded
        synchronized(this) {
            if (loadAttempted) return isLoaded
            loadAttempted = true
            try {
                System.loadLibrary("astmora_mesh_android")
                isLoaded = true
                loadError = ""
            } catch (t: Throwable) {
                isLoaded = false
                loadError = t.message ?: t.javaClass.simpleName
                Log.w(TAG, "Failed to load libastmora_mesh_android.so: $loadError", t)
            }
            return isLoaded
        }
    }

    @JvmStatic
    external fun nativeStart(dataDir: String, preferredPort: Int, deviceName: String): Int

    @JvmStatic
    external fun nativeGetAuthToken(): String

    @JvmStatic
    external fun nativeAttachTunFd(rawFd: Int, interfaceName: String, mtu: Int): String

    @JvmStatic
    external fun nativeDetachTun(): String

    @JvmStatic
    external fun nativeNotifyNetworkChange()

    @JvmStatic
    external fun nativeGetLastError(): String
}

internal object EmbeddedMeshEngine {
    const val DEFAULT_PORT = 18765
    private val startMutex = Mutex()
    private val json = Json {
        ignoreUnknownKeys = true
        isLenient = true
    }

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var boundPort: Int = -1

    @Volatile
    private var bearerToken: String = ""

    fun init(context: Context) {
        appContext = context.applicationContext
    }

    internal fun appContextOrNull(): Context? = appContext

    fun currentBaseUrl(): String? {
        val p = boundPort
        return if (p in 1..65535) "http://127.0.0.1:$p" else null
    }

    fun isEmbeddedBaseUrl(url: String): Boolean {
        val cur = currentBaseUrl() ?: return false
        val clean = url.trim().trimEnd('/')
        return clean == cur || clean.startsWith("$cur/")
    }

    fun authToken(): String? {
        val existing = bearerToken.trim()
        if (existing.isNotBlank()) return existing
        if (EmbeddedMeshNative.isLoaded && boundPort in 1..65535) {
            val fetched = runCatching { EmbeddedMeshNative.nativeGetAuthToken() }
                .getOrDefault("")
                .trim()
            if (fetched.isNotBlank()) {
                bearerToken = fetched
                return fetched
            }
        }
        return null
    }

    fun authTokenForUrl(url: String): String =
        if (isEmbeddedBaseUrl(url)) authToken().orEmpty() else ""

    suspend fun ensureStarted(context: Context? = null): Result<String> {
        context?.let { init(it) }
        currentBaseUrl()?.let { existingUrl ->
            if (bearerToken.isBlank()) {
                authToken()
            }
            return Result.success(existingUrl)
        }

        return startMutex.withLock {
            currentBaseUrl()?.let { existingUrl ->
                if (bearerToken.isBlank()) {
                    authToken()
                }
                return@withLock Result.success(existingUrl)
            }
            withContext(Dispatchers.IO) {
                val ctx = appContext
                    ?: return@withContext Result.failure(IllegalStateException("EmbeddedMeshEngine 尚未初始化 Context"))
                if (!EmbeddedMeshNative.ensureLoaded()) {
                    return@withContext Result.failure(
                        IllegalStateException(
                            "无法加载内置组网引擎（${EmbeddedMeshNative.loadError.ifBlank { "不支持的 CPU 架构" }}）",
                        ),
                    )
                }
                val dataDir = File(ctx.filesDir, "mesh")
                if (!dataDir.exists()) dataDir.mkdirs()
                val deviceName = Build.MODEL.orEmpty().trim().ifBlank { "Android" }
                val port = runCatching {
                    EmbeddedMeshNative.nativeStart(dataDir.absolutePath, DEFAULT_PORT, deviceName)
                }.getOrElse { err ->
                    return@withContext Result.failure(
                        IllegalStateException("启动内置组网引擎异常：${err.message ?: err.javaClass.simpleName}"),
                    )
                }
                if (port <= 0 || port > 65535) {
                    val detail = runCatching { EmbeddedMeshNative.nativeGetLastError() }.getOrDefault("")
                    return@withContext Result.failure(
                        IllegalStateException(detail.ifBlank { "启动内置组网引擎失败（port=$port）" }),
                    )
                }
                boundPort = port
                bearerToken = runCatching { EmbeddedMeshNative.nativeGetAuthToken() }
                    .getOrDefault("")
                    .trim()
                Result.success("http://127.0.0.1:$port")
            }
        }
    }

    fun attachTunFd(
        rawFd: Int,
        interfaceName: String = "tun0",
        mtu: Int = 1380,
    ): Result<MeshTunStatusData> {
        if (!EmbeddedMeshNative.ensureLoaded()) {
            if (rawFd >= 0) {
                runCatching { ParcelFileDescriptor.adoptFd(rawFd).close() }
            }
            return Result.failure(IllegalStateException("内置组网引擎未加载"))
        }
        val raw = try {
            EmbeddedMeshNative.nativeAttachTunFd(rawFd, interfaceName, mtu)
        } catch (err: LinkageError) {
            // Native JNI symbol was never entered, so Rust never took ownership of `rawFd`.
            if (rawFd >= 0) {
                runCatching { ParcelFileDescriptor.adoptFd(rawFd).close() }
            }
            return Result.failure(IllegalStateException(err.message ?: "挂载 VPN 虚拟网卡失败"))
        } catch (err: Throwable) {
            return Result.failure(IllegalStateException(err.message ?: "挂载 VPN 虚拟网卡失败"))
        }
        return parseTunResult(raw)
    }

    fun detachTun(): Result<MeshTunStatusData> {
        if (!EmbeddedMeshNative.isLoaded) {
            return Result.success(MeshTunStatusData(enabled = false, running = false))
        }
        val raw = runCatching { EmbeddedMeshNative.nativeDetachTun() }
            .getOrElse { return Result.failure(IllegalStateException(it.message ?: "关闭 VPN 虚拟网卡失败")) }
        return parseTunResult(raw)
    }

    fun notifyNetworkChange() {
        if (!EmbeddedMeshNative.isLoaded || boundPort !in 1..65535) return
        runCatching { EmbeddedMeshNative.nativeNotifyNetworkChange() }
    }

    private fun parseTunResult(raw: String): Result<MeshTunStatusData> {
        val obj = runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull()
            ?: return Result.failure(IllegalStateException("解析虚拟网卡状态失败"))
        val err = (obj["error"] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()
        if (err.isNotEmpty()) {
            return Result.failure(IllegalStateException(err))
        }
        return Result.success(MeshNetworkClient.parseTunStatus(obj))
    }
}

private val VPN_PACKAGE_NAME_REGEX = Regex("^[A-Za-z][A-Za-z0-9_]*(\\.[A-Za-z][A-Za-z0-9_]*)+$")

/**
 * Sanitizes per-app VPN capture target packages:
 * - trims whitespace and deduplicates while preserving insertion order;
 * - keeps only syntactically valid Android application package names;
 * - ALWAYS removes `selfPackage` (Astmora itself) so embedded iroh/Mesh sockets can never loop
 *   back into `tun0`.
 */
internal fun normalizeVpnAllowedPackages(
    raw: Collection<String>,
    selfPackage: String = "",
): List<String> {
    val cleanSelf = selfPackage.trim()
    val out = LinkedHashSet<String>()
    for (entry in raw) {
        val pkg = entry.trim()
        if (pkg.isEmpty() || pkg == cleanSelf) continue
        if (!VPN_PACKAGE_NAME_REGEX.matches(pkg)) continue
        out.add(pkg)
    }
    return out.toList()
}

internal data class AstmoraVpnState(
    val running: Boolean = false,
    val meshIp: String = "",
    val lastError: String = "",
    val allowedPackages: List<String> = emptyList(),
)

private data class PersistedTunnelParams(
    val meshIp: String,
    val mtu: Int,
    val allowedPackages: List<String>,
)

class AstmoraVpnService : VpnService() {
    companion object {
        private const val TAG = "AstmoraVpnService"
        private const val ACTION_START = "ai.astmora.workbench.vpn.START"
        private const val ACTION_STOP = "ai.astmora.workbench.vpn.STOP"
        private const val EXTRA_MESH_IP = "mesh_ip"
        private const val EXTRA_MTU = "mtu"
        private const val EXTRA_ALLOWED_PACKAGES = "allowed_packages"
        private const val EXTRA_REQUEST_ID = "request_id"
        private const val CHANNEL_ID = "astmora_mesh_vpn"
        private const val NOTIF_ID = 10880
        // Virtual non-public DNS IP (matches `astmora_mesh::exit_stack::VIRTUAL_VPN_DNS_IP`) so
        // Android 9+ Opportunistic Private DNS (DoT TCP/853) and Android 13+ hardcoded DoH
        // (`1.1.1.1` / `8.8.8.8`) never silently bypass our anti-pollution Split-DNS resolver.
        private const val VIRTUAL_VPN_DNS_IP = "198.18.0.2"
        private const val NETWORK_CHANGE_DEBOUNCE_MS = 1_500L
        private const val STICKY_READY_TIMEOUT_MS = 15_000L
        private const val PREFS_NAME = "astmora_mesh_vpn"
        private const val PREF_MESH_IP = "mesh_ip"
        private const val PREF_MTU = "mtu"
        private const val PREF_ALLOWED_PACKAGES = "allowed_packages"
        private const val PREF_SAVED_CAPTURE_PACKAGES = "saved_capture_packages"

        private val _stateFlow = MutableStateFlow(AstmoraVpnState())
        internal val stateFlow: StateFlow<AstmoraVpnState> = _stateFlow.asStateFlow()

        private val nextRequestId = AtomicLong(0L)
        private val pendingStarts = ConcurrentHashMap<Long, CompletableDeferred<Result<MeshTunStatusData>>>()
        private val pendingStops = ConcurrentHashMap<Long, CompletableDeferred<Result<MeshTunStatusData>>>()
        private val detachIoScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        internal fun isTransitioning(): Boolean =
            pendingStarts.isNotEmpty() || pendingStops.isNotEmpty()

        internal fun readSavedCapturePackages(context: Context): List<String> {
            val raw = runCatching {
                context.getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                    .getString(PREF_SAVED_CAPTURE_PACKAGES, "")
                    .orEmpty()
            }.getOrDefault("")
            if (raw.isBlank()) return emptyList()
            return normalizeVpnAllowedPackages(raw.split('\n', ','), context.packageName)
        }

        internal fun saveCapturePackages(context: Context, packages: Collection<String>): List<String> {
            val cleaned = normalizeVpnAllowedPackages(packages, context.packageName)
            runCatching {
                context.getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                    .edit()
                    .putString(PREF_SAVED_CAPTURE_PACKAGES, cleaned.joinToString("\n"))
                    .apply()
            }
            return cleaned
        }

        internal suspend fun startAndAwait(
            context: Context,
            meshIp: String,
            mtu: Int = 1380,
            allowedPackages: List<String> = readSavedCapturePackages(context),
        ): Result<MeshTunStatusData> {
            val cleanIp = meshIp.trim()
            if (cleanIp.isEmpty()) {
                return Result.failure(IllegalStateException("尚未分配组网虚拟 IP（10.123.45.x），请先接入组网"))
            }
            val normalizedAllowed = normalizeVpnAllowedPackages(allowedPackages, context.packageName)
            if (allowedPackages.any { it.isNotBlank() } && normalizedAllowed.isEmpty()) {
                return Result.failure(
                    IllegalStateException("抓包白名单无有效目标包名（不可包含 Astmora 自身或非法包名）"),
                )
            }
            val requestId = nextRequestId.incrementAndGet()
            val deferred = CompletableDeferred<Result<MeshTunStatusData>>()
            pendingStarts[requestId] = deferred

            val intent = Intent(context, AstmoraVpnService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_MESH_IP, cleanIp)
                putExtra(EXTRA_MTU, mtu)
                putStringArrayListExtra(EXTRA_ALLOWED_PACKAGES, ArrayList(normalizedAllowed))
                putExtra(EXTRA_REQUEST_ID, requestId)
            }
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            }.onFailure { err ->
                pendingStarts.remove(requestId)
                return Result.failure(
                    IllegalStateException("拉起 Android VPN 服务失败：${err.message ?: err.javaClass.simpleName}"),
                )
            }

            return try {
                withTimeoutOrNull(10_000L) { deferred.await() }
                    ?: Result.failure(IllegalStateException("等待 Android VPN 启动超时"))
            } finally {
                pendingStarts.remove(requestId)
            }
        }

        internal suspend fun stopAndAwait(context: Context): Result<MeshTunStatusData> {
            val requestId = nextRequestId.incrementAndGet()
            val deferred = CompletableDeferred<Result<MeshTunStatusData>>()
            pendingStops[requestId] = deferred

            val intent = Intent(context, AstmoraVpnService::class.java).apply {
                action = ACTION_STOP
                putExtra(EXTRA_REQUEST_ID, requestId)
            }
            val started = runCatching { context.startService(intent) }.isSuccess
            if (!started) {
                pendingStops.remove(requestId)
                val detached = withContext(Dispatchers.IO) { EmbeddedMeshEngine.detachTun() }
                _stateFlow.value = AstmoraVpnState(running = false)
                return detached
            }
            return try {
                withTimeoutOrNull(5_000L) { deferred.await() }
                    ?: run {
                        val detached = withContext(Dispatchers.IO) { EmbeddedMeshEngine.detachTun() }
                        _stateFlow.value = AstmoraVpnState(running = false)
                        detached
                    }
            } finally {
                pendingStops.remove(requestId)
            }
        }
    }

    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** Serializes all VPN lifecycle transitions (start / stop / revoke) so they never race over TUN. */
    private val lifecycleMutex = Mutex()
    private val lifecycleGeneration = AtomicLong(0L)

    @Volatile
    private var activeStartJob: Job? = null

    @Volatile
    private var underlyingNetworkCallback: ConnectivityManager.NetworkCallback? = null

    @Volatile
    private var lastUnderlyingNetworkId: Long = -1L

    @Volatile
    private var lastLinkSignature: String = ""

    @Volatile
    private var lastNetworkNotifyAtMs: Long = 0L

    @Volatile
    private var networkDebounceJob: Job? = null

    private fun scheduleNetworkChangeNotify(reason: String) {
        val now = SystemClock.elapsedRealtime()
        val elapsed = now - lastNetworkNotifyAtMs
        networkDebounceJob?.cancel()
        if (elapsed >= NETWORK_CHANGE_DEBOUNCE_MS) {
            lastNetworkNotifyAtMs = now
            Log.i(TAG, "Underlying network changed ($reason); notifying EmbeddedMeshEngine")
            EmbeddedMeshEngine.notifyNetworkChange()
        } else {
            val remaining = (NETWORK_CHANGE_DEBOUNCE_MS - elapsed).coerceAtLeast(100L)
            networkDebounceJob = serviceScope.launch {
                delay(remaining)
                lastNetworkNotifyAtMs = SystemClock.elapsedRealtime()
                Log.i(TAG, "Underlying network changed (trailing debounce: $reason); notifying EmbeddedMeshEngine")
                EmbeddedMeshEngine.notifyNetworkChange()
            }
        }
    }

    private fun registerUnderlyingNetworkMonitor() {
        unregisterUnderlyingNetworkMonitor()
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val netId = network.networkHandle
                val prev = lastUnderlyingNetworkId
                lastUnderlyingNetworkId = netId
                runCatching { setUnderlyingNetworks(arrayOf(network)) }
                // Skip initial registration callback; notify Rust only on actual network switches.
                if (prev == -1L || prev == netId) return
                scheduleNetworkChangeNotify("default-available $prev -> $netId")
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                val netId = network.networkHandle
                val sig = buildString {
                    append(linkProperties.interfaceName.orEmpty())
                    append('|')
                    append(linkProperties.linkAddresses.joinToString(",") { it.toString() })
                }
                val prevSig = lastLinkSignature
                lastLinkSignature = sig
                if (lastUnderlyingNetworkId == -1L) {
                    lastUnderlyingNetworkId = netId
                    runCatching { setUnderlyingNetworks(arrayOf(network)) }
                    return
                }
                if (netId == lastUnderlyingNetworkId) {
                    runCatching { setUnderlyingNetworks(arrayOf(network)) }
                }
                if (prevSig.isNotEmpty() && prevSig != sig) {
                    scheduleNetworkChangeNotify("link-properties-changed ($netId)")
                }
            }

            override fun onLost(network: Network) {
                if (network.networkHandle == lastUnderlyingNetworkId) {
                    lastUnderlyingNetworkId = 0L
                    lastLinkSignature = ""
                    runCatching { setUnderlyingNetworks(null) }
                    scheduleNetworkChangeNotify("default-lost (${network.networkHandle})")
                }
            }
        }
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                cm.registerDefaultNetworkCallback(cb)
            } else {
                val req = NetworkRequest.Builder()
                    .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                    .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                    .build()
                cm.registerNetworkCallback(req, cb)
            }
            underlyingNetworkCallback = cb
        }.onFailure { err ->
            Log.w(TAG, "Failed to register underlying network callback: ${err.message}")
        }
    }

    private fun unregisterUnderlyingNetworkMonitor() {
        networkDebounceJob?.cancel()
        networkDebounceJob = null
        val cb = underlyingNetworkCallback ?: return
        underlyingNetworkCallback = null
        lastUnderlyingNetworkId = -1L
        lastLinkSignature = ""
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        runCatching { cm.unregisterNetworkCallback(cb) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                val requestId = intent.getLongExtra(EXTRA_REQUEST_ID, 0L)
                launchTunnelStop(requestId = requestId, clearPersisted = true)
                return START_NOT_STICKY
            }

            ACTION_START -> {
                val meshIp = intent.getStringExtra(EXTRA_MESH_IP).orEmpty().trim()
                val mtu = intent.getIntExtra(EXTRA_MTU, 1380).coerceIn(576, 1500)
                val allowedPackages = intent.getStringArrayListExtra(EXTRA_ALLOWED_PACKAGES)
                    ?.let { normalizeVpnAllowedPackages(it, packageName) }
                    ?: emptyList()
                val requestId = intent.getLongExtra(EXTRA_REQUEST_ID, 0L)
                val promoted = launchTunnelStart(
                    meshIp = meshIp,
                    mtu = mtu,
                    allowedPackages = allowedPackages,
                    requestId = requestId,
                    waitForMeshReady = false,
                )
                return if (promoted) START_STICKY else START_NOT_STICKY
            }

            else -> {
                // Sticky restart (intent == null) or Always-on VPN restart (`android.net.VpnService`).
                val persisted = readPersistedTunnelParams()
                if (persisted == null) {
                    Log.w(TAG, "sticky/always-on restart without persisted tunnel parameters; stopping")
                    _stateFlow.value = AstmoraVpnState(running = false)
                    serviceScope.launch {
                        withContext(Dispatchers.Main) {
                            runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                            stopSelf()
                        }
                    }
                    return START_NOT_STICKY
                }
                Log.i(
                    TAG,
                    "sticky/always-on restart; waiting for embedded Mesh before rebuilding tunnel (${persisted.meshIp}, apps=${persisted.allowedPackages.size})",
                )
                val promoted = launchTunnelStart(
                    meshIp = persisted.meshIp,
                    mtu = persisted.mtu,
                    allowedPackages = persisted.allowedPackages,
                    requestId = 0L,
                    waitForMeshReady = true,
                )
                return if (promoted) START_STICKY else START_NOT_STICKY
            }
        }
    }

    private fun launchTunnelStop(requestId: Long, clearPersisted: Boolean) {
        val gen = lifecycleGeneration.incrementAndGet()
        activeStartJob?.cancel()
        activeStartJob = null
        unregisterUnderlyingNetworkMonitor()
        if (clearPersisted) {
            clearPersistedTunnelParams()
        }
        serviceScope.launch {
            val res = lifecycleMutex.withLock {
                if (lifecycleGeneration.get() != gen) {
                    return@withLock Result.success(MeshTunStatusData(enabled = false, running = false))
                }
                unregisterUnderlyingNetworkMonitor()
                val detached = EmbeddedMeshEngine.detachTun()
                _stateFlow.value = AstmoraVpnState(running = false)
                detached
            }
            if (requestId > 0L) {
                pendingStops.remove(requestId)?.complete(res)
            }
            if (lifecycleGeneration.get() == gen) {
                withContext(Dispatchers.Main) {
                    if (lifecycleGeneration.get() == gen) {
                        runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                        stopSelf()
                    }
                }
            }
        }
    }

    /**
     * Starts (or restarts) the mesh tunnel, serialized with stop/revoke through [lifecycleMutex].
     * Returns `false` if promoting to a foreground service failed (in which case the service stops
     * immediately instead of crashing 5s later with `ForegroundServiceDidNotStartInTimeException`).
     */
    private fun launchTunnelStart(
        meshIp: String,
        mtu: Int,
        allowedPackages: List<String>,
        requestId: Long,
        waitForMeshReady: Boolean,
    ): Boolean {
        val gen = lifecycleGeneration.incrementAndGet()
        activeStartJob?.cancel()
        val effectiveAllowed = normalizeVpnAllowedPackages(allowedPackages, packageName)
        val fgErr = promoteToForeground(meshIp, effectiveAllowed)
        if (fgErr != null) {
            val msg = "无法进入前台保活服务（请检查通知权限或电池优化）：$fgErr"
            Log.e(TAG, "promoteToForeground failed; aborting VPN start: $msg")
            _stateFlow.value = AstmoraVpnState(running = false, lastError = msg)
            if (requestId > 0L) {
                pendingStarts.remove(requestId)?.complete(Result.failure(IllegalStateException(msg)))
            }
            runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
            stopSelf()
            return false
        }

        val job = serviceScope.launch {
            val result = lifecycleMutex.withLock {
                if (lifecycleGeneration.get() != gen) {
                    return@withLock Result.failure(IllegalStateException("VPN 启动已被取消"))
                }
                val started = startVpnTunnel(meshIp, mtu, effectiveAllowed, gen, waitForMeshReady)
                if (lifecycleGeneration.get() != gen) {
                    // A stop/revoke or newer start arrived while we were establishing the tunnel.
                    if (started.isSuccess) {
                        unregisterUnderlyingNetworkMonitor()
                        EmbeddedMeshEngine.detachTun()
                    }
                    return@withLock Result.failure(IllegalStateException("VPN 启动已被新操作中止"))
                }
                started
            }
            if (lifecycleGeneration.get() != gen) {
                if (requestId > 0L) {
                    pendingStarts.remove(requestId)?.complete(result)
                }
                return@launch
            }
            result.fold(
                onSuccess = { snap ->
                    val effectiveIp = snap.meshIp.ifBlank { meshIp }
                    _stateFlow.value = AstmoraVpnState(
                        running = snap.running,
                        meshIp = effectiveIp,
                        lastError = "",
                        allowedPackages = effectiveAllowed,
                    )
                    persistTunnelParams(effectiveIp, mtu, effectiveAllowed)
                    if (requestId > 0L) {
                        pendingStarts.remove(requestId)?.complete(Result.success(snap))
                    }
                },
                onFailure = { err ->
                    val msg = err.message ?: "开启 Android VPN 失败"
                    Log.w(TAG, "startVpnTunnel failed: $msg", err)
                    _stateFlow.value = AstmoraVpnState(running = false, lastError = msg)
                    if (requestId > 0L) {
                        pendingStarts.remove(requestId)?.complete(Result.failure(err))
                    }
                    if (lifecycleGeneration.get() == gen) {
                        withContext(Dispatchers.Main) {
                            if (lifecycleGeneration.get() == gen) {
                                runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                                stopSelf()
                            }
                        }
                    }
                },
            )
        }
        activeStartJob = job
        return true
    }

    /**
     * Stores the parameters needed to rebuild the tunnel after the process is killed, so a
     * sticky restart can restore it.
     */
    private fun persistTunnelParams(meshIp: String, mtu: Int, allowedPackages: List<String>) {
        runCatching {
            getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                .edit()
                .putString(PREF_MESH_IP, meshIp)
                .putInt(PREF_MTU, mtu)
                .putString(PREF_ALLOWED_PACKAGES, allowedPackages.joinToString("\n"))
                .apply()
        }.onFailure { err ->
            Log.w(TAG, "failed to persist tunnel parameters: ${err.message}")
        }
    }

    private fun readPersistedTunnelParams(): PersistedTunnelParams? {
        val prefs = runCatching { getSharedPreferences(PREFS_NAME, MODE_PRIVATE) }.getOrNull()
            ?: return null
        val ip = prefs.getString(PREF_MESH_IP, null)?.trim().orEmpty()
        if (ip.isEmpty()) return null
        val allowedRaw = prefs.getString(PREF_ALLOWED_PACKAGES, "").orEmpty()
        val allowed = if (allowedRaw.isBlank()) {
            emptyList()
        } else {
            normalizeVpnAllowedPackages(allowedRaw.split('\n', ','), packageName)
        }
        return PersistedTunnelParams(
            meshIp = ip,
            mtu = prefs.getInt(PREF_MTU, 1380).coerceIn(576, 1500),
            allowedPackages = allowed,
        )
    }

    private fun clearPersistedTunnelParams() {
        runCatching {
            getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                .edit()
                .remove(PREF_MESH_IP)
                .remove(PREF_MTU)
                .remove(PREF_ALLOWED_PACKAGES)
                .apply()
        }.onFailure { err ->
            Log.w(TAG, "failed to clear persisted tunnel parameters: ${err.message}")
        }
    }

    private suspend fun awaitEmbeddedMeshReady(
        embeddedUrl: String,
        fallbackIp: String,
        gen: Long,
    ): Result<String> {
        val deadline = SystemClock.elapsedRealtime() + STICKY_READY_TIMEOUT_MS
        val backoffsMs = longArrayOf(300L, 500L, 800L, 1_000L, 1_500L)
        var attempt = 0
        while (SystemClock.elapsedRealtime() < deadline) {
            if (lifecycleGeneration.get() != gen) {
                return Result.failure(IllegalStateException("VPN 重连已被取消"))
            }
            val status = LocalMeshClient.fetchStatus(embeddedUrl).getOrNull()
            if (status != null) {
                if (status.status == "ready") {
                    val liveIp = status.meshIp.ifBlank { fallbackIp }
                    if (liveIp.isNotBlank()) {
                        return Result.success(liveIp)
                    }
                } else if (status.status == "disabled") {
                    return Result.failure(IllegalStateException("内置组网尚未接入 Hub，无法自动重建 VPN"))
                }
            }
            val waitMs = backoffsMs[attempt.coerceAtMost(backoffsMs.lastIndex)]
            attempt++
            val remaining = deadline - SystemClock.elapsedRealtime()
            if (remaining <= 0L) break
            delay(waitMs.coerceAtMost(remaining))
        }
        return Result.failure(IllegalStateException("等待内置组网重连就绪超时（15s），已暂停 VPN 重建"))
    }

    private suspend fun startVpnTunnel(
        meshIp: String,
        mtu: Int,
        allowedPackages: List<String>,
        gen: Long,
        waitForMeshReady: Boolean,
    ): Result<MeshTunStatusData> {
        if (meshIp.isEmpty()) {
            return Result.failure(IllegalStateException("缺少组网虚拟 IP"))
        }
        val embeddedUrl = EmbeddedMeshEngine.ensureStarted(applicationContext)
            .getOrElse { return Result.failure(it) }

        val effectiveIp = if (waitForMeshReady) {
            awaitEmbeddedMeshReady(embeddedUrl, meshIp, gen)
                .getOrElse { return Result.failure(it) }
        } else {
            meshIp
        }

        if (lifecycleGeneration.get() != gen) {
            return Result.failure(IllegalStateException("VPN 启动已被取消"))
        }

        // Verify native library is loaded BEFORE establishing the system VPN interface or detaching fd.
        if (!EmbeddedMeshNative.ensureLoaded()) {
            return Result.failure(
                IllegalStateException(
                    "内置组网引擎未加载（${EmbeddedMeshNative.loadError.ifBlank { "不支持的 CPU 架构" }}）",
                ),
            )
        }

        // Detach any prior TUN handle cleanly before building the new VpnService interface.
        EmbeddedMeshEngine.detachTun()

        val effectiveAllowed = normalizeVpnAllowedPackages(allowedPackages, packageName)
        val sessionLabel = if (effectiveAllowed.isNotEmpty()) {
            "Astmora Capture (${effectiveAllowed.take(2).joinToString(",")})"
        } else {
            "Astmora Mesh ($effectiveIp)"
        }
        val builder = Builder()
            .setSession(sessionLabel)
            .addAddress(effectiveIp, 24)
            .addRoute("0.0.0.0", 0)
            // Capture IPv6 too: the exit carries IPv4 only, so without this an app's IPv6 traffic
            // bypasses the VPN and goes straight to the carrier. With the route in place the native
            // stack answers ICMPv6 Port Unreachable and apps fall back to IPv4 immediately.
            // The ULA address is required for the kernel to accept an IPv6 default route on tun0.
            .addAddress("fd00:a57:4d6f:7261::1", 128)
            .addRoute("::", 0)
            .addDnsServer(VIRTUAL_VPN_DNS_IP)
            .setMtu(mtu)

        if (effectiveAllowed.isNotEmpty()) {
            // Per-app capture whitelist mode: ONLY route listed packages into tun0.
            // `packageName` (Astmora itself) was already stripped by `normalizeVpnAllowedPackages`,
            // so Astmora's own Mesh QUIC/Hub sockets stay off tun0 (zero routing loop) without
            // mixing `addAllowedApplication` and `addDisallowedApplication` (forbidden by Android).
            val missing = mutableListOf<String>()
            for (pkg in effectiveAllowed) {
                runCatching { builder.addAllowedApplication(pkg) }.onFailure {
                    missing.add(pkg)
                }
            }
            if (missing.size == effectiveAllowed.size) {
                return Result.failure(
                    IllegalStateException("抓包白名单中的应用均未安装：${missing.joinToString(", ")}"),
                )
            }
            if (missing.isNotEmpty()) {
                Log.w(TAG, "Skipped uninstalled capture target packages: ${missing.joinToString(", ")}")
            }
        } else {
            // Full-device Mesh mode: exclude Astmora itself so iroh QUIC/Hub traffic and direct
            // China/LAN bypass sockets inside libastmora_mesh_android.so never loop back into tun0.
            // Fail closed if exclusion fails to avoid establishing a guaranteed 100% routing loop.
            runCatching { builder.addDisallowedApplication(packageName) }.onFailure { err ->
                return Result.failure(
                    IllegalStateException(
                        "无法排除 Astmora 自身流量（防止 VPN 路由环路），已中止开启：${err.message ?: err.javaClass.simpleName}",
                    ),
                )
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            builder.setMetered(false)
        }

        val pfd = runCatching { builder.establish() }.getOrElse { err ->
            return Result.failure(
                IllegalStateException("建立系统 VPN 虚拟网卡失败：${err.message ?: err.javaClass.simpleName}"),
            )
        } ?: return Result.failure(IllegalStateException("系统未授予 VPN 权限或 VPN 通道被占用"))

        var transferredToNative = false
        try {
            if (lifecycleGeneration.get() != gen) {
                return Result.failure(IllegalStateException("VPN 启动已被取消"))
            }
            if (!EmbeddedMeshNative.ensureLoaded()) {
                return Result.failure(IllegalStateException("内置组网引擎未加载"))
            }
            // Transfer exclusive ownership of the raw TUN fd to Rust `RawFdGuard` / `FdTunDevice::from_owned_fd`.
            val rawFd = pfd.detachFd()
            transferredToNative = true
            val attached = EmbeddedMeshEngine.attachTunFd(rawFd, "tun0", mtu)
            if (attached.isSuccess) {
                registerUnderlyingNetworkMonitor()
            }
            return attached
        } finally {
            if (!transferredToNative) {
                runCatching { pfd.close() }
            }
        }
    }

    /** Returns `null` on success, or the error reason string if `startForeground` failed. */
    private fun promoteToForeground(meshIp: String, allowedPackages: List<String> = emptyList()): String? {
        val channelId = CHANNEL_ID
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            if (nm?.getNotificationChannel(channelId) == null) {
                nm?.createNotificationChannel(
                    NotificationChannel(
                        channelId,
                        "Astmora 虚拟网卡 (VPN)",
                        NotificationManager.IMPORTANCE_LOW,
                    ).apply {
                        description = "免 Root 组网虚拟网卡后台保活通知"
                        setShowBadge(false)
                    },
                )
            }
        }

        val launchIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pi = PendingIntent.getActivity(
            this,
            0,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, channelId)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        val notif = builder
            .setContentTitle(
                if (allowedPackages.isNotEmpty()) {
                    "Astmora 单应用抓包 VPN 运行中"
                } else {
                    "Astmora 组网与出口 VPN 运行中"
                },
            )
            .setContentText(
                if (allowedPackages.isNotEmpty()) {
                    val preview = allowedPackages.take(2).joinToString(", ")
                    val suffix = if (allowedPackages.size > 2) " 等 ${allowedPackages.size} 个" else ""
                    "仅接管：$preview$suffix · 不影响其他应用"
                } else if (meshIp.isNotBlank()) {
                    "本机虚拟 IP：$meshIp/24 · 智能分流出口已接管"
                } else {
                    "10.123.45.0/24 组网与智能分流出口"
                },
            )
            .setSmallIcon(R.mipmap.ic_launcher)
            .setOngoing(true)
            .setContentIntent(pi)
            .build()

        return runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            } else {
                startForeground(NOTIF_ID, notif)
            }
        }.exceptionOrNull()?.let { err ->
            err.message ?: err.javaClass.simpleName
        }
    }

    override fun onRevoke() {
        Log.i(TAG, "Android system revoked AstmoraVpnService")
        launchTunnelStop(requestId = 0L, clearPersisted = true)
        super.onRevoke()
    }

    override fun onDestroy() {
        lifecycleGeneration.incrementAndGet()
        activeStartJob?.cancel()
        activeStartJob = null
        unregisterUnderlyingNetworkMonitor()
        // NOTE: Do NOT call `clearPersistedTunnelParams()` here! When the OS kills the service
        // under memory pressure, `onDestroy()` runs before a `START_STICKY` restart, which needs
        // the persisted parameters to rebuild the tunnel. Only explicit `ACTION_STOP` / `onRevoke`
        // clears persisted parameters.
        _stateFlow.value = AstmoraVpnState(running = false)
        serviceScope.cancel()
        // Detach native TUN off the main thread to avoid blocking `onDestroy()` and causing ANR.
        detachIoScope.launch {
            EmbeddedMeshEngine.detachTun()
        }
        super.onDestroy()
    }
}
