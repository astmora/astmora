package ai.astmora.workbench

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.VpnService
import android.os.Build
import android.os.SystemClock
import android.util.Log
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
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

    fun init(context: Context) {
        appContext = context.applicationContext
    }

    fun currentBaseUrl(): String? {
        val p = boundPort
        return if (p in 1..65535) "http://127.0.0.1:$p" else null
    }

    fun isEmbeddedBaseUrl(url: String): Boolean {
        val cur = currentBaseUrl() ?: return false
        return url.trim().trimEnd('/') == cur
    }

    suspend fun ensureStarted(context: Context? = null): Result<String> {
        context?.let { init(it) }
        currentBaseUrl()?.let { return Result.success(it) }

        return startMutex.withLock {
            currentBaseUrl()?.let { return@withLock Result.success(it) }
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
            return Result.failure(IllegalStateException("内置组网引擎未加载"))
        }
        val raw = runCatching {
            EmbeddedMeshNative.nativeAttachTunFd(rawFd, interfaceName, mtu)
        }.getOrElse { err ->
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

internal data class AstmoraVpnState(
    val running: Boolean = false,
    val meshIp: String = "",
    val lastError: String = "",
)

class AstmoraVpnService : VpnService() {
    companion object {
        private const val TAG = "AstmoraVpnService"
        private const val ACTION_START = "ai.astmora.workbench.vpn.START"
        private const val ACTION_STOP = "ai.astmora.workbench.vpn.STOP"
        private const val EXTRA_MESH_IP = "mesh_ip"
        private const val EXTRA_MTU = "mtu"
        private const val CHANNEL_ID = "astmora_mesh_vpn"
        private const val NOTIF_ID = 10880
        // Virtual non-public DNS IP (matches `astmora_mesh::exit_stack::VIRTUAL_VPN_DNS_IP`) so
        // Android 9+ Opportunistic Private DNS (DoT TCP/853) and Android 13+ hardcoded DoH
        // (`1.1.1.1` / `8.8.8.8`) never silently bypass our anti-pollution Split-DNS resolver.
        private const val VIRTUAL_VPN_DNS_IP = "198.18.0.2"
        private const val NETWORK_CHANGE_DEBOUNCE_MS = 1_500L
        private const val PREFS_NAME = "astmora_mesh_vpn"
        private const val PREF_MESH_IP = "mesh_ip"
        private const val PREF_MTU = "mtu"

        private val _stateFlow = MutableStateFlow(AstmoraVpnState())
        internal val stateFlow: StateFlow<AstmoraVpnState> = _stateFlow.asStateFlow()

        @Volatile
        private var pendingStart: CompletableDeferred<Result<MeshTunStatusData>>? = null

        @Volatile
        private var pendingStop: CompletableDeferred<Result<MeshTunStatusData>>? = null

        internal suspend fun startAndAwait(
            context: Context,
            meshIp: String,
            mtu: Int = 1380,
        ): Result<MeshTunStatusData> {
            val cleanIp = meshIp.trim()
            if (cleanIp.isEmpty()) {
                return Result.failure(IllegalStateException("尚未分配组网虚拟 IP（10.123.45.x），请先接入组网"))
            }
            val deferred = CompletableDeferred<Result<MeshTunStatusData>>()
            pendingStart?.cancel()
            pendingStart = deferred

            val intent = Intent(context, AstmoraVpnService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_MESH_IP, cleanIp)
                putExtra(EXTRA_MTU, mtu)
            }
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            }.onFailure { err ->
                pendingStart = null
                return Result.failure(
                    IllegalStateException("拉起 Android VPN 服务失败：${err.message ?: err.javaClass.simpleName}"),
                )
            }

            return withTimeoutOrNull(10_000L) { deferred.await() }
                ?: Result.failure(IllegalStateException("等待 Android VPN 启动超时"))
        }

        internal suspend fun stopAndAwait(context: Context): Result<MeshTunStatusData> {
            val deferred = CompletableDeferred<Result<MeshTunStatusData>>()
            pendingStop?.cancel()
            pendingStop = deferred

            val intent = Intent(context, AstmoraVpnService::class.java).apply {
                action = ACTION_STOP
            }
            val started = runCatching { context.startService(intent) }.isSuccess
            if (!started) {
                pendingStop = null
                val detached = withContext(Dispatchers.IO) { EmbeddedMeshEngine.detachTun() }
                _stateFlow.value = AstmoraVpnState(running = false)
                return detached
            }
            return withTimeoutOrNull(5_000L) { deferred.await() }
                ?: run {
                    val detached = withContext(Dispatchers.IO) { EmbeddedMeshEngine.detachTun() }
                    _stateFlow.value = AstmoraVpnState(running = false)
                    detached
                }
        }
    }

    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** Serializes tunnel (re)starts so two overlapping requests cannot fight over the TUN fd. */
    private val startMutex = Mutex()

    @Volatile
    private var underlyingNetworkCallback: ConnectivityManager.NetworkCallback? = null

    @Volatile
    private var lastUnderlyingNetworkId: Long = -1L

    @Volatile
    private var lastNetworkNotifyAtMs: Long = 0L

    private fun registerUnderlyingNetworkMonitor() {
        unregisterUnderlyingNetworkMonitor()
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        val req = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val netId = network.networkHandle
                val prev = lastUnderlyingNetworkId
                lastUnderlyingNetworkId = netId
                // Skip initial registration callback; notify Rust only on actual network switches.
                if (prev == -1L || prev == netId) return
                val now = SystemClock.elapsedRealtime()
                if (now - lastNetworkNotifyAtMs < NETWORK_CHANGE_DEBOUNCE_MS) return
                lastNetworkNotifyAtMs = now
                Log.i(TAG, "Underlying network switched ($prev -> $netId); notifying EmbeddedMeshEngine")
                EmbeddedMeshEngine.notifyNetworkChange()
            }

            override fun onLost(network: Network) {
                if (network.networkHandle == lastUnderlyingNetworkId) {
                    lastUnderlyingNetworkId = 0L
                }
            }
        }
        runCatching {
            cm.registerNetworkCallback(req, cb)
            underlyingNetworkCallback = cb
        }.onFailure { err ->
            Log.w(TAG, "Failed to register underlying network callback: ${err.message}")
        }
    }

    private fun unregisterUnderlyingNetworkMonitor() {
        val cb = underlyingNetworkCallback ?: return
        underlyingNetworkCallback = null
        lastUnderlyingNetworkId = -1L
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        runCatching { cm.unregisterNetworkCallback(cb) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                unregisterUnderlyingNetworkMonitor()
                clearPersistedTunnelParams()
                serviceScope.launch {
                    val res = EmbeddedMeshEngine.detachTun()
                    _stateFlow.value = AstmoraVpnState(running = false)
                    pendingStop?.complete(res)
                    pendingStop = null
                    withContext(Dispatchers.Main) {
                        runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                        stopSelf()
                    }
                }
                return START_NOT_STICKY
            }

            ACTION_START -> {
                val meshIp = intent.getStringExtra(EXTRA_MESH_IP).orEmpty().trim()
                val mtu = intent.getIntExtra(EXTRA_MTU, 1380).coerceIn(576, 1500)
                launchTunnelStart(meshIp, mtu)
                return START_STICKY
            }

            else -> {
                // A sticky restart delivers a NULL intent: the system killed the process and
                // wants the service back. The mesh IP / MTU only ever travelled in the intent,
                // so without the persisted copy the restart did nothing while the UI kept
                // reporting "running" for a tunnel that no longer existed.
                val persisted = readPersistedTunnelParams()
                if (persisted == null) {
                    Log.w(TAG, "sticky restart without persisted tunnel parameters; stopping")
                    _stateFlow.value = AstmoraVpnState(running = false)
                    serviceScope.launch {
                        withContext(Dispatchers.Main) {
                            runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                            stopSelf()
                        }
                    }
                    return START_NOT_STICKY
                }
                val (meshIp, mtu) = persisted
                Log.i(TAG, "sticky restart; rebuilding the mesh tunnel for $meshIp")
                launchTunnelStart(meshIp, mtu)
                return START_STICKY
            }
        }
    }

    /**
     * Starts (or restarts) the mesh tunnel.
     *
     * Serialized through [startMutex]: two overlapping starts would otherwise both detach the
     * previous TUN handle and race on `establish()`, and the loser of that race tore down the
     * winner's interface while reporting "启动失败".
     */
    private fun launchTunnelStart(meshIp: String, mtu: Int) {
        promoteToForeground(meshIp)
        serviceScope.launch {
            val result = startMutex.withLock { startVpnTunnel(meshIp, mtu) }
            result.fold(
                onSuccess = { snap ->
                    _stateFlow.value = AstmoraVpnState(
                        running = snap.running,
                        meshIp = snap.meshIp.ifBlank { meshIp },
                        lastError = "",
                    )
                    persistTunnelParams(meshIp, mtu)
                    pendingStart?.complete(Result.success(snap))
                    pendingStart = null
                },
                onFailure = { err ->
                    val msg = err.message ?: "开启 Android VPN 失败"
                    Log.w(TAG, "startVpnTunnel failed: $msg", err)
                    _stateFlow.value = AstmoraVpnState(running = false, lastError = msg)
                    pendingStart?.complete(Result.failure(err))
                    pendingStart = null
                    withContext(Dispatchers.Main) {
                        runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                        stopSelf()
                    }
                },
            )
        }
    }

    /**
     * Stores the parameters needed to rebuild the tunnel after the process is killed, so a
     * sticky restart can restore it.
     */
    private fun persistTunnelParams(meshIp: String, mtu: Int) {
        runCatching {
            getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                .edit()
                .putString(PREF_MESH_IP, meshIp)
                .putInt(PREF_MTU, mtu)
                .apply()
        }.onFailure { err ->
            Log.w(TAG, "failed to persist tunnel parameters: ${err.message}")
        }
    }

    private fun readPersistedTunnelParams(): Pair<String, Int>? {
        val prefs = runCatching { getSharedPreferences(PREFS_NAME, MODE_PRIVATE) }.getOrNull()
            ?: return null
        val ip = prefs.getString(PREF_MESH_IP, null)?.trim().orEmpty()
        if (ip.isEmpty()) return null
        return ip to prefs.getInt(PREF_MTU, 1380).coerceIn(576, 1500)
    }

    private fun clearPersistedTunnelParams() {
        runCatching {
            getSharedPreferences(PREFS_NAME, MODE_PRIVATE).edit().clear().apply()
        }.onFailure { err ->
            Log.w(TAG, "failed to clear persisted tunnel parameters: ${err.message}")
        }
    }

    private suspend fun startVpnTunnel(meshIp: String, mtu: Int): Result<MeshTunStatusData> {
        if (meshIp.isEmpty()) {
            return Result.failure(IllegalStateException("缺少组网虚拟 IP"))
        }
        EmbeddedMeshEngine.ensureStarted(applicationContext).onFailure { return Result.failure(it) }
        // Detach any prior TUN handle cleanly before building the new VpnService interface.
        EmbeddedMeshEngine.detachTun()

        val builder = Builder()
            .setSession("Astmora Mesh ($meshIp)")
            .addAddress(meshIp, 24)
            .addRoute("0.0.0.0", 0)
            // Capture IPv6 too: the exit carries IPv4 only, so without this an app's IPv6 traffic
            // bypasses the VPN and goes straight to the carrier. With the route in place the native
            // stack answers ICMPv6 Port Unreachable and apps fall back to IPv4 immediately.
            // The ULA address is required for the kernel to accept an IPv6 default route on tun0.
            .addAddress("fd00:a57:4d6f:7261::1", 128)
            .addRoute("::", 0)
            .addDnsServer(VIRTUAL_VPN_DNS_IP)
            .setMtu(mtu)
        // Exclude Astmora itself so iroh QUIC/Hub traffic and direct China/LAN bypass sockets
        // inside libastmora_mesh_android.so never loop back into tun0.
        runCatching { builder.addDisallowedApplication(packageName) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            builder.setMetered(false)
        }

        val pfd = runCatching { builder.establish() }.getOrElse { err ->
            return Result.failure(
                IllegalStateException("建立系统 VPN 虚拟网卡失败：${err.message ?: err.javaClass.simpleName}"),
            )
        } ?: return Result.failure(IllegalStateException("系统未授予 VPN 权限或 VPN 通道被占用"))

        // Transfer exclusive ownership of the raw TUN fd to Rust `FdTunDevice::from_owned_fd`.
        val rawFd = pfd.detachFd()
        val attached = EmbeddedMeshEngine.attachTunFd(rawFd, "tun0", mtu)
        if (attached.isSuccess) {
            registerUnderlyingNetworkMonitor()
        }
        return attached
    }

    private fun promoteToForeground(meshIp: String) {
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
            .setContentTitle("Astmora 组网与出口 VPN 运行中")
            .setContentText(if (meshIp.isNotBlank()) "本机虚拟 IP：$meshIp/24 · 智能分流出口已接管" else "10.123.45.0/24 组网与智能分流出口")
            .setSmallIcon(R.mipmap.ic_launcher)
            .setOngoing(true)
            .setContentIntent(pi)
            .build()

        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            } else {
                startForeground(NOTIF_ID, notif)
            }
        }.onFailure { err ->
            Log.w(TAG, "startForeground failed (continuing VpnService): ${err.message}")
        }
    }

    override fun onRevoke() {
        Log.i(TAG, "Android system revoked AstmoraVpnService")
        unregisterUnderlyingNetworkMonitor()
        clearPersistedTunnelParams()
        serviceScope.launch {
            EmbeddedMeshEngine.detachTun()
            _stateFlow.value = AstmoraVpnState(running = false)
            withContext(Dispatchers.Main) {
                runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                stopSelf()
            }
        }
        super.onRevoke()
    }

    override fun onDestroy() {
        unregisterUnderlyingNetworkMonitor()
        clearPersistedTunnelParams()
        EmbeddedMeshEngine.detachTun()
        _stateFlow.value = AstmoraVpnState(running = false)
        serviceScope.cancel()
        super.onDestroy()
    }
}
