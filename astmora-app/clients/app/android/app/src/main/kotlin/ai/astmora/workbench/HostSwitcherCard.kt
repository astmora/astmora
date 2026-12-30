package ai.astmora.workbench

import android.content.Context
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

@Immutable
private data class UnifiedDeviceEntry(
    val key: String,
    val name: String,
    val isActiveHost: Boolean = false,
    val isThisPhone: Boolean = false,
    val isLocalRootHost: Boolean = false,
    val isPhone: Boolean = false,
    val isWeb: Boolean = false,
    val online: Boolean = false,
    val probeReachable: Boolean? = null,
    val latencyMs: Long = 0L,
    val statusBadge: String = "",
    val subtitle: String = "",
    val directBaseUrl: String = "",
    val directLinkLabel: String = "",
    val savedSpace: ServerHostSpace? = null,
    val discoveredHost: DiscoveredHost? = null,
    val meshPeer: MeshNodeItem? = null,
    val meshApiBase: String = "",
    val controlDevice: ControlDeviceItem? = null,
    val registeredDevice: RegisteredDevice? = null,
) {
    val requiresControlApproval: Boolean
        get() = controlDevice?.requiresApproval == true ||
            (meshPeer != null && meshPeer.relation != "self" && meshPeer.relation != "mesh_group")

    val canRemoteControl: Boolean
        get() = !isThisPhone && !isLocalRootHost && !isWeb && (
            (controlDevice != null && controlDevice.online) ||
                directBaseUrl.isNotBlank() ||
                (meshPeer != null && meshPeer.online && meshApiBase.isNotBlank())
            )

    val canSwitchHost: Boolean
        get() = !isActiveHost && (
            savedSpace != null ||
                discoveredHost != null ||
                (meshPeer != null && meshPeer.online && meshApiBase.isNotBlank())
            )
}

private fun normDeviceKey(raw: String): String =
    sanitizeHostDisplayName(raw)
        .lowercase()
        .removeSuffix("桌面端")
        .trim()
        .removeSuffix("-dev")
        .replace(Regex("[\\s._-]+"), "")
private fun platformLabel(rawOs: String, isPhone: Boolean, isWeb: Boolean): String = when {
    isWeb -> "网页终端"
    rawOs.contains("windows", ignoreCase = true) -> "Windows"
    rawOs.contains("linux", ignoreCase = true) -> "Linux"
    rawOs.contains("macos", ignoreCase = true) || rawOs.contains("darwin", ignoreCase = true) -> "macOS"
    rawOs.contains("android", ignoreCase = true) || isPhone -> "Android"
    rawOs.contains("harmony", ignoreCase = true) -> "HarmonyOS"
    else -> ""
}

/**
 * 统一设备与主机列表：
 * 将「主机切换（已保存主机）」、「发现的主机（局域网/Mesh）」、「可访问组网主机」、「远程操控设备」
 * 以及「当前主机多端设备」自动去重合并到一张清单中，支持一键切换主机、远程操控桌面/手机、
 * Ping 测速、扫码配对与设备改名/清理。
 */
internal fun extractMeshNodeIdFromSpace(space: ServerHostSpace): String? {
    val raw = space.daemonId.trim()
    if (!raw.startsWith("mesh:", ignoreCase = true)) return null
    return raw.substring(5).trim().ifBlank { null }
}

internal fun isLoopbackEndpointUrl(url: String): Boolean {
    val lower = url.trim().lowercase()
    return lower.contains("127.0.0.1") || lower.contains("localhost") || lower.contains("[::1]")
}

internal fun formatSpaceSubtitleAddr(space: ServerHostSpace, rawAddrText: String): String {
    if (extractMeshNodeIdFromSpace(space) != null && isLoopbackEndpointUrl(rawAddrText)) {
        return "跨网隧道"
    }
    return rawAddrText
}

internal suspend fun switchHostSpaceWithMeshHeal(
    context: Context,
    space: ServerHostSpace,
    preferredMeshBase: String = "",
): Result<String> {
    val cleanName = sanitizeHostDisplayName(space.name).ifBlank { space.name.trim() }
    val meshNodeId = extractMeshNodeIdFromSpace(space)
    if (meshNodeId != null) {
        val localBase = preferredMeshBase.trim().ifBlank {
            runCatching { LocalMeshClient.resolveLocalBaseUrl(context) }.getOrDefault("")
        }
        if (localBase.isBlank()) {
            return Result.failure(IllegalStateException("本机内核 Mesh 未就绪，无法重建 $cleanName 隧道"))
        }
        return LocalMeshClient.openTunnel(localBase, meshNodeId).fold(
            onSuccess = { tunnel ->
                ServerEndpointStore.upsertMeshTunnelEndpoint(
                    context = context,
                    nodeId = tunnel.nodeId,
                    nodeName = cleanName,
                    localUrl = tunnel.localUrl,
                    activate = true,
                ).map {
                    "已通过 Mesh 切换到：$cleanName"
                }
            },
            onFailure = { err ->
                Result.failure(
                    IllegalStateException("开启 $cleanName Mesh 隧道失败：${err.message ?: "请检查跨端授权或网络"}"),
                )
            },
        )
    }
    ServerEndpointStore.selectHostSpace(context, space.key)
    return Result.success("已切换到主机：$cleanName")
}

internal suspend fun healActiveMeshTunnelIfStale(
    context: Context,
    preferredMeshBase: String = "",
): Boolean {
    val active = ServerEndpointStore.activeHostSpace(context) ?: return false
    val meshNodeId = extractMeshNodeIdFromSpace(active) ?: return false
    val cleanName = sanitizeHostDisplayName(active.name).ifBlank { active.name.trim() }
    val activeUrl = ServerEndpointStore.activeBaseUrl(context).trim()
    if (activeUrl.isNotBlank()) {
        val probe = WorkbenchApi.probeEndpoint(activeUrl)
        if (probe.reachable) return false
    }
    val localBase = preferredMeshBase.trim().ifBlank {
        runCatching { LocalMeshClient.resolveLocalBaseUrl(context) }.getOrDefault("")
    }
    if (localBase.isBlank()) return false
    val reopened = LocalMeshClient.openTunnel(localBase, meshNodeId).getOrNull() ?: return false
    val saved = ServerEndpointStore.upsertMeshTunnelEndpoint(
        context = context,
        nodeId = reopened.nodeId,
        nodeName = cleanName,
        localUrl = reopened.localUrl,
        activate = true,
    ).isSuccess
    return saved
}

object BridgeMeshTunnelHealer {
    private val inFlight = java.util.concurrent.atomic.AtomicBoolean(false)
    private val lastAttemptMs = java.util.concurrent.atomic.AtomicLong(0L)
    private const val COOLDOWN_MS = 8_000L

    @JvmStatic
    fun healAsync(context: Context, onHealed: Runnable?) {
        val now = android.os.SystemClock.elapsedRealtime()
        val prev = lastAttemptMs.get()
        if (prev != 0L && now - prev < COOLDOWN_MS) return
        if (!inFlight.compareAndSet(false, true)) return
        lastAttemptMs.set(now)
        val appCtx = context.applicationContext
        kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO).launch {
            try {
                EmbeddedMeshEngine.init(appCtx)
                ServerEndpointStore.init(appCtx)
                val healed = runCatching { healActiveMeshTunnelIfStale(appCtx) }.getOrDefault(false)
                if (healed) {
                    android.util.Log.i("AstmoraBridge", "auto-healed stale loopback Mesh tunnel endpoint")
                    onHealed?.run()
                }
            } finally {
                inFlight.set(false)
            }
        }
    }
}

@Immutable
internal data class QuickSwitchHostOption(
    val key: String,
    val deviceName: String,
    val badge: String,
    val active: Boolean,
    val online: Boolean,
    val isLocalRoot: Boolean = false,
    val isLan: Boolean = false,
    val targetSpace: ServerHostSpace? = null,
    val targetDiscovered: DiscoveredHost? = null,
    val targetMeshPeer: MeshNodeItem? = null,
    val meshBaseUrl: String = "",
)

private val GENERIC_SPACE_NAMES = setOf("局域网", "公网", "默认服务器", "自定义服务器")

private fun isGenericSpaceName(raw: String): Boolean {
    val cleaned = sanitizeHostDisplayName(raw)
    return cleaned.isEmpty() || cleaned in GENERIC_SPACE_NAMES
}

internal fun isSwitchableMeshHostPeer(peer: MeshNodeItem, selfNodeId: String): Boolean {
    if (!peer.online) return false
    val id = peer.nodeId.trim()
    if (id.isEmpty() || (selfNodeId.isNotBlank() && id == selfNodeId)) return false
    if (peer.relation != "self" && !peer.scopes.contains("workbench")) return false
    val osLower = peer.os.trim().lowercase()
    if (osLower == "android" || osLower == "ios") return false
    return true
}

internal fun buildQuickSwitchHostOptions(
    spaces: List<ServerHostSpace>,
    probes: Map<String, ServerEndpointProbe>,
    discovered: List<DiscoveredHost>,
    meshPeers: List<MeshNodeItem>,
    meshSelfNodeId: String,
    localMeshReady: Boolean,
    localMeshBase: String,
    hasTokenForUrl: (String) -> Boolean = { false },
): List<QuickSwitchHostOption> {
    class MergedDevice(
        var option: QuickSwitchHostOption,
        val meshNodeIds: MutableSet<String> = LinkedHashSet(),
        val daemonIds: MutableSet<String> = LinkedHashSet(),
        val hosts: MutableSet<String> = LinkedHashSet(),
        val normNames: MutableSet<String> = LinkedHashSet(),
    )

    val merged = ArrayList<MergedDevice>()
    val canUseMesh = localMeshReady && localMeshBase.isNotBlank()
    val lanDiscovered = discovered.filter { it.source == HostDiscoverySource.Lan && it.baseUrl.isNotBlank() }

    fun nonLoopbackHost(url: String): String {
        if (url.isBlank() || isLoopbackEndpointUrl(url)) return ""
        return hostPartOf(url)
    }

    fun findMatch(
        meshIds: Collection<String>,
        daemonIds: Collection<String>,
        hosts: Collection<String>,
        normName: String,
    ): MergedDevice? = merged.firstOrNull { entry ->
        meshIds.any { it.isNotBlank() && it in entry.meshNodeIds } ||
            daemonIds.any { it.isNotBlank() && it != MANUAL_SPACE_KEY && it in entry.daemonIds } ||
            hosts.any { it.isNotBlank() && it in entry.hosts } ||
            (normName.isNotBlank() && normName in entry.normNames)
    }

    fun registerIdentity(
        target: MergedDevice,
        meshIds: Collection<String>,
        daemonIds: Collection<String>,
        hosts: Collection<String>,
        normName: String,
    ) {
        meshIds.filter { it.isNotBlank() }.forEach { target.meshNodeIds.add(it) }
        daemonIds.filter { it.isNotBlank() && it != MANUAL_SPACE_KEY }.forEach { target.daemonIds.add(it) }
        hosts.filter { it.isNotBlank() }.forEach { target.hosts.add(it) }
        if (normName.isNotBlank()) target.normNames.add(normName)
    }

    // Process active space first, then named spaces, then generic manual spaces so named hosts own the device slot.
    val orderedSpaces = spaces.sortedWith(
        compareByDescending<ServerHostSpace> { it.active }
            .thenBy { isGenericSpaceName(it.name) },
    )

    for (space in orderedSpaces) {
        val probe = probes[space.key]
        val cleanSpaceName = sanitizeHostDisplayName(space.name).ifBlank { space.name.trim() }
        val spaceNorm = if (isGenericSpaceName(cleanSpaceName)) "" else normDeviceKey(cleanSpaceName)
        val isLocalRoot = space.daemonId == LOCAL_ROOT_DAEMON_ID
        val spaceMeshId = extractMeshNodeIdFromSpace(space).orEmpty()
        val spaceHosts = space.endpoints.mapNotNull { ep -> nonLoopbackHost(ep.baseUrl).ifBlank { null } }.toSet()

        val matchedLan = if (isLocalRoot) {
            null
        } else {
            lanDiscovered.firstOrNull { d ->
                (space.daemonId.isNotBlank() && d.daemonId == space.daemonId) ||
                    (spaceMeshId.isNotBlank() && d.meshNodeId == spaceMeshId) ||
                    (d.lanIp().isNotBlank() && d.lanIp() in spaceHosts) ||
                    (spaceNorm.isNotBlank() && normDeviceKey(d.name) == spaceNorm)
            }
        }
        val matchedPeer = if (isLocalRoot) {
            null
        } else {
            meshPeers.firstOrNull { p ->
                (spaceMeshId.isNotBlank() && p.nodeId == spaceMeshId) ||
                    (matchedLan != null && matchedLan.meshNodeId.isNotBlank() && p.nodeId == matchedLan.meshNodeId) ||
                    (spaceNorm.isNotBlank() && normDeviceKey(p.name) == spaceNorm && p.online)
            }
        }

        val probeOnline = probe?.reachable == true
        val peerSwitchable = matchedPeer != null && canUseMesh && isSwitchableMeshHostPeer(matchedPeer, meshSelfNodeId)
        val lanReachable = matchedLan != null && (!matchedLan.requireAuth || hasTokenForUrl(matchedLan.baseUrl) || space.endpoints.any { it.deviceToken.isNotBlank() })

        val isOnlineAndSwitchable = when {
            isLocalRoot -> probeOnline
            spaceMeshId.isNotBlank() -> (matchedPeer?.online == true && canUseMesh) || probeOnline
            else -> probeOnline || lanReachable || peerSwitchable
        }

        if (!space.active && !isOnlineAndSwitchable) continue

        val bestName = when {
            isLocalRoot -> "本机内核"
            !isGenericSpaceName(cleanSpaceName) -> cleanSpaceName
            matchedLan != null && matchedLan.name.isNotBlank() -> sanitizeHostDisplayName(matchedLan.name)
            matchedPeer != null && matchedPeer.name.isNotBlank() -> sanitizeHostDisplayName(matchedPeer.name)
            else -> cleanSpaceName.ifBlank { spaceHosts.firstOrNull() ?: "主机" }
        }
        val bestNorm = if (isGenericSpaceName(bestName)) "" else normDeviceKey(bestName)
        val meshIds = listOfNotNull(
            spaceMeshId.ifBlank { null },
            matchedLan?.meshNodeId?.ifBlank { null },
            matchedPeer?.nodeId?.ifBlank { null },
        )
        val daemonIds = listOfNotNull(
            space.daemonId.takeIf { it.isNotBlank() && !it.startsWith("mesh:", ignoreCase = true) },
            matchedLan?.daemonId?.takeIf { it.isNotBlank() },
        )
        val allHosts = buildSet {
            addAll(spaceHosts)
            matchedLan?.lanIp()?.takeIf { it.isNotBlank() }?.let { add(it) }
        }

        val existing = findMatch(meshIds, daemonIds, allHosts, bestNorm)
        if (existing != null) {
            registerIdentity(existing, meshIds, daemonIds, allHosts, bestNorm)
            if (isGenericSpaceName(existing.option.deviceName) && !isGenericSpaceName(bestName)) {
                existing.option = existing.option.copy(deviceName = bestName)
            }
            continue
        }

        val badge = when {
            isLocalRoot -> "本机内核"
            matchedLan != null -> if (matchedLan.latencyMs > 0) "局域网 · ${matchedLan.latencyMs}ms" else "局域网"
            spaceMeshId.isNotBlank() || peerSwitchable -> "Mesh"
            space.endpoints.any { it.enabled && it.kind == ServerNetworkKind.Lan && !isLoopbackEndpointUrl(it.baseUrl) } -> "局域网"
            else -> "公网"
        }
        val useMeshPeerSwitch = !space.active && spaceMeshId.isBlank() && !probeOnline && !lanReachable && peerSwitchable
        val option = QuickSwitchHostOption(
            key = "space:${space.key}",
            deviceName = bestName,
            badge = badge,
            active = space.active,
            online = isOnlineAndSwitchable || space.active,
            isLocalRoot = isLocalRoot,
            isLan = matchedLan != null || badge.startsWith("局域网"),
            targetSpace = if (useMeshPeerSwitch) null else space,
            targetDiscovered = if (!space.active && !probeOnline && lanReachable) matchedLan else null,
            targetMeshPeer = if (useMeshPeerSwitch) matchedPeer else null,
            meshBaseUrl = if (canUseMesh) localMeshBase else "",
        )
        val item = MergedDevice(option)
        registerIdentity(item, meshIds, daemonIds, allHosts, bestNorm)
        merged.add(item)
    }

    // Add online switchable LAN hosts not already represented
    for (host in lanDiscovered) {
        if (host.requireAuth && !hasTokenForUrl(host.baseUrl)) continue
        val cleanName = sanitizeHostDisplayName(host.name).ifBlank { host.daemonId.take(12) }
        val norm = if (isGenericSpaceName(cleanName)) "" else normDeviceKey(cleanName)
        val meshIds = listOfNotNull(host.meshNodeId.ifBlank { null })
        val daemonIds = listOfNotNull(host.daemonId.ifBlank { null })
        val hosts = listOfNotNull(host.lanIp().ifBlank { null })
        val existing = findMatch(meshIds, daemonIds, hosts, norm)
        if (existing != null) {
            registerIdentity(existing, meshIds, daemonIds, hosts, norm)
            continue
        }
        val badge = if (host.latencyMs > 0) "局域网 · ${host.latencyMs}ms" else "局域网"
        val item = MergedDevice(
            QuickSwitchHostOption(
                key = "lan:${host.daemonId}",
                deviceName = cleanName,
                badge = badge,
                active = false,
                online = true,
                isLan = true,
                targetDiscovered = host,
                meshBaseUrl = if (canUseMesh) localMeshBase else "",
            ),
        )
        registerIdentity(item, meshIds, daemonIds, hosts, norm)
        merged.add(item)
    }

    // Add online switchable Mesh host peers not already represented
    if (canUseMesh) {
        for (peer in meshPeers) {
            if (!isSwitchableMeshHostPeer(peer, meshSelfNodeId)) continue
            val cleanName = sanitizeHostDisplayName(peer.name).ifBlank { peer.nodeId.take(12) }
            val norm = if (isGenericSpaceName(cleanName)) "" else normDeviceKey(cleanName)
            val existing = findMatch(listOf(peer.nodeId), emptyList(), emptyList(), norm)
            if (existing != null) {
                registerIdentity(existing, listOf(peer.nodeId), emptyList(), emptyList(), norm)
                continue
            }
            val item = MergedDevice(
                QuickSwitchHostOption(
                    key = "mesh:${peer.nodeId}",
                    deviceName = cleanName,
                    badge = "Mesh",
                    active = false,
                    online = true,
                    targetMeshPeer = peer,
                    meshBaseUrl = localMeshBase,
                ),
            )
            registerIdentity(item, listOf(peer.nodeId), emptyList(), emptyList(), norm)
            merged.add(item)
        }
    }

    return merged.map { it.option }.sortedWith(
        compareByDescending<QuickSwitchHostOption> { it.active }
            .thenByDescending { it.isLocalRoot }
            .thenByDescending { it.isLan }
            .thenBy { it.deviceName.lowercase() },
    )
}

internal suspend fun loadQuickSwitchHostOptions(
    context: Context,
    forceRefreshDiscovery: Boolean = false,
): List<QuickSwitchHostOption> = coroutineScope {
    val spaces = ServerEndpointStore.hostSpaces(context)
    val probesJob = async {
        spaces.map { space ->
            async {
                val candidates = space.endpoints.filter { it.enabled }.ifEmpty { space.endpoints }
                var best: ServerEndpointProbe? = null
                for (ep in candidates) {
                    val probe = WorkbenchApi.probeEndpoint(ep.baseUrl)
                    if (probe.reachable) {
                        best = probe
                        break
                    }
                    if (best == null) best = probe
                }
                space.key to (best ?: ServerEndpointProbe(false, message = "无可用路由"))
            }
        }.awaitAll().toMap()
    }
    val discJob = async {
        runCatching {
            if (forceRefreshDiscovery) HostDiscoveryCache.refresh(context) else HostDiscoveryCache.refreshIfStale(context)
        }.getOrDefault(HostDiscoveryCache.hosts.value)
    }
    val meshJob = async {
        val localBase = runCatching { LocalMeshClient.resolveLocalBaseUrl() }.getOrDefault("")
        if (localBase.isBlank()) {
            Triple("", false, Pair("", emptyList<MeshNodeItem>()))
        } else {
            val status = LocalMeshClient.fetchStatus(localBase).getOrNull()
            if (status != null && status.status == "ready") {
                val peers = LocalMeshClient.listNodes(localBase).getOrDefault(emptyList())
                Triple(localBase, true, Pair(status.nodeId, peers))
            } else {
                Triple(localBase, false, Pair("", emptyList()))
            }
        }
    }
    val probes = probesJob.await()
    val discovered = discJob.await()
    val (localBase, localReady, selfAndPeers) = meshJob.await()
    buildQuickSwitchHostOptions(
        spaces = spaces,
        probes = probes,
        discovered = discovered,
        meshPeers = selfAndPeers.second,
        meshSelfNodeId = selfAndPeers.first,
        localMeshReady = localReady,
        localMeshBase = localBase,
        hasTokenForUrl = { url -> ServerEndpointStore.tokenForUrl(url).isNotBlank() },
    )
}

internal suspend fun switchQuickHostOption(
    context: Context,
    option: QuickSwitchHostOption,
): Result<String> {
    if (option.active) return Result.success("当前已连接：${option.deviceName}")
    option.targetDiscovered?.let { host ->
        if (host.baseUrl.isNotBlank()) {
            return ServerEndpointStore.upsertDiscoveredHost(
                context = context,
                daemonId = host.daemonId,
                name = sanitizeHostDisplayName(host.name).ifBlank { option.deviceName },
                baseUrl = host.baseUrl,
                activate = true,
            ).map { "已切换到：${option.deviceName}" }
        }
    }
    option.targetSpace?.let { space ->
        return switchHostSpaceWithMeshHeal(context, space, option.meshBaseUrl)
    }
    option.targetMeshPeer?.let { peer ->
        val meshBase = option.meshBaseUrl.trim().ifBlank {
            runCatching { LocalMeshClient.resolveLocalBaseUrl() }.getOrDefault("")
        }
        if (meshBase.isBlank()) {
            return Result.failure(IllegalStateException("本机内核 Mesh 未就绪，无法连接到 ${option.deviceName}"))
        }
        return LocalMeshClient.openTunnel(meshBase, peer.nodeId).fold(
            onSuccess = { tunnel ->
                ServerEndpointStore.upsertMeshTunnelEndpoint(
                    context = context,
                    nodeId = tunnel.nodeId,
                    nodeName = option.deviceName,
                    localUrl = tunnel.localUrl,
                    activate = true,
                ).map { "已通过 Mesh 切换到：${option.deviceName}" }
            },
            onFailure = { err ->
                Result.failure(
                    IllegalStateException("连接 ${option.deviceName} 失败：${err.message ?: "请检查网络或跨端授权"}"),
                )
            },
        )
    }
    return Result.failure(IllegalStateException("该设备暂不可切换"))
}
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun HostSwitcherCard(
    context: Context,
    serverConfigRevision: Int = 0,
    onHostsChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val myDeviceId = remember(context) { WorkbenchApi.deviceId(context) }

    var spaces by remember { mutableStateOf(ServerEndpointStore.hostSpaces(context)) }
    var probes by remember { mutableStateOf<Map<String, ServerEndpointProbe>>(emptyMap()) }
    var probeUrls by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
    val discovered by HostDiscoveryCache.hosts.collectAsState()
    val scanning by HostDiscoveryCache.scanning.collectAsState()
    val activeRemoteSession by RemoteControlSessionManager.session.collectAsState()
    var scannedOnce by remember { mutableStateOf(HostDiscoveryCache.hasResult) }

    var controlDevices by remember { mutableStateOf<List<ControlDeviceItem>>(emptyList()) }
    var registeredDevices by remember { mutableStateOf<List<RegisteredDevice>>(emptyList()) }
    var meshPeers by remember { mutableStateOf<List<MeshNodeItem>>(emptyList()) }
    var meshSelfNodeId by remember { mutableStateOf("") }
    var localMeshBase by remember { mutableStateOf("") }
    var localMeshReady by remember { mutableStateOf(false) }
    var pingResults by remember { mutableStateOf<Map<String, MeshPingResult>>(emptyMap()) }

    var refreshingAll by remember { mutableStateOf(false) }
    var busyKey by remember { mutableStateOf("") }
    var pairingBusy by remember { mutableStateOf(false) }
    var pairTarget by remember { mutableStateOf<DiscoveredHost?>(null) }
    var pairImportOpen by remember { mutableStateOf(false) }
    var secondaryExpanded by remember { mutableStateOf(false) }
    var renameTarget by remember { mutableStateOf<UnifiedDeviceEntry?>(null) }
    var renameDraft by remember { mutableStateOf("") }
    var voiceControlTarget by remember { mutableStateOf<Triple<String, String, Boolean>?>(null) }

    fun refreshSpaces() {
        spaces = ServerEndpointStore.hostSpaces(context)
    }

    suspend fun probeSaved() {
        val current = ServerEndpointStore.hostSpaces(context)
        spaces = current
        val results = coroutineScope {
            current.map { space ->
                async {
                    val candidates = space.endpoints.filter { it.enabled }.ifEmpty { space.endpoints }
                    var best: ServerEndpointProbe? = null
                    var bestUrl = ""
                    for (ep in candidates) {
                        val probe = WorkbenchApi.probeEndpoint(ep.baseUrl)
                        if (probe.reachable) {
                            best = probe
                            bestUrl = ep.baseUrl
                            break
                        }
                        if (best == null) best = probe
                    }
                    Triple(space.key, best ?: ServerEndpointProbe(false, message = "无可用路由"), bestUrl)
                }
            }.awaitAll()
        }
        probes = results.associate { it.first to it.second }
        probeUrls = results.mapNotNull { if (it.third.isNotBlank()) it.first to it.third else null }.toMap()
    }

    suspend fun refreshRemoteSources(forceRefresh: Boolean) = coroutineScope {
        val ctrlJob = async { RemoteControlApi.fetchControlDevices(context, refresh = forceRefresh).getOrDefault(emptyList()) }
        val regJob = async { WorkbenchApi.devices(context).getOrDefault(emptyList()) }
        val meshJob = async {
            val activeBase = ServerEndpointStore.activeBaseUrl(context).trim().trimEnd('/')
            val localBase = runCatching { LocalMeshClient.resolveLocalBaseUrl() }.getOrDefault("")
            var selfId = ""
            var peers = emptyList<MeshNodeItem>()
            var locReady = false

            if (localBase.isNotBlank()) {
                val st = LocalMeshClient.fetchStatus(localBase).getOrNull()
                if (st != null && st.status == "ready") {
                    locReady = true
                    selfId = st.nodeId
                    peers = LocalMeshClient.listNodes(localBase).getOrDefault(emptyList())
                }
            }
            if (peers.isEmpty() && activeBase.isNotBlank() && !activeBase.equals(localBase, ignoreCase = true)) {
                val st = LocalMeshClient.fetchStatus(activeBase).getOrNull()
                if (st != null && st.status == "ready") {
                    if (selfId.isBlank()) selfId = st.nodeId
                    peers = LocalMeshClient.listNodes(activeBase).getOrDefault(emptyList())
                }
            }
            Triple(Triple(localBase, locReady, selfId), peers, Unit)
        }

        controlDevices = ctrlJob.await()
        registeredDevices = regJob.await()
        val (metaTriple, fetchedPeers, _) = meshJob.await()
        localMeshBase = metaTriple.first
        localMeshReady = metaTriple.second
        meshSelfNodeId = metaTriple.third
        meshPeers = fetchedPeers
    }

    suspend fun scanAll(forceRefresh: Boolean = true) {
        refreshingAll = true
        try {
            coroutineScope {
                val discJob = async {
                    val found = HostDiscoveryCache.refresh(context)
                    var healed = false
                    val savedIds = ServerEndpointStore.hostSpaces(context).map { it.daemonId }.toSet()
                    for (host in found) {
                        if (host.source != HostDiscoverySource.Lan || host.daemonId !in savedIds) continue
                        val known = ServerEndpointStore.endpoints(context)
                            .any { it.baseUrl.equals(host.baseUrl, ignoreCase = true) }
                        if (!known) {
                            ServerEndpointStore.upsertDiscoveredHost(
                                context,
                                host.daemonId,
                                host.name,
                                host.baseUrl,
                                activate = false,
                            )
                            healed = true
                        }
                    }
                    scannedOnce = true
                    if (healed) {
                        refreshSpaces()
                        onHostsChanged()
                    }
                }
                val probeJob = async { probeSaved() }
                val remoteJob = async { refreshRemoteSources(forceRefresh) }
                discJob.await()
                probeJob.await()
                remoteJob.await()
            }
            if (localMeshReady && localMeshBase.isNotBlank()) {
                val healedMesh = healActiveMeshTunnelIfStale(context, localMeshBase)
                if (healedMesh) {
                    refreshSpaces()
                    probeSaved()
                    onHostsChanged()
                }
            }
        } finally {
            refreshingAll = false
        }
    }

    fun switchToSpace(space: ServerHostSpace) {
        val meshNodeId = extractMeshNodeIdFromSpace(space)
        if (meshNodeId != null) {
            busyKey = "switch:${space.key}"
            scope.launch {
                switchHostSpaceWithMeshHeal(context, space, localMeshBase).fold(
                    onSuccess = { msg ->
                        refreshSpaces()
                        onHostsChanged()
                        Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                        scanAll(forceRefresh = false)
                    },
                    onFailure = { err ->
                        Toast.makeText(context, err.message ?: "切换 Mesh 主机失败", Toast.LENGTH_LONG).show()
                    },
                )
                busyKey = ""
            }
            return
        }
        ServerEndpointStore.selectHostSpace(context, space.key)
        refreshSpaces()
        onHostsChanged()
        Toast.makeText(context, "已切换到主机：${space.name}", Toast.LENGTH_SHORT).show()
    }

    fun connectDiscovered(host: DiscoveredHost) {
        when (host.source) {
            HostDiscoverySource.Lan -> {
                val hasToken = ServerEndpointStore.deviceTokenForDaemon(context, host.daemonId).isNotBlank()
                if (host.requireAuth && !hasToken) {
                    pairTarget = host
                    return
                }
                ServerEndpointStore.upsertDiscoveredHost(context, host.daemonId, host.name, host.baseUrl, activate = true)
                    .onSuccess {
                        refreshSpaces()
                        onHostsChanged()
                        Toast.makeText(context, "已切换到主机：${host.name}", Toast.LENGTH_SHORT).show()
                        scope.launch { scanAll(forceRefresh = false) }
                    }
                    .onFailure {
                        Toast.makeText(context, it.message ?: "切换失败", Toast.LENGTH_SHORT).show()
                    }
            }
            HostDiscoverySource.Mesh -> {
                busyKey = "connect:${host.daemonId}"
                scope.launch {
                    val base = LocalMeshClient.resolveLocalBaseUrl()
                    LocalMeshClient.openTunnel(base, host.meshNodeId).fold(
                        onSuccess = { tunnel ->
                            ServerEndpointStore.upsertMeshTunnelEndpoint(
                                context = context,
                                nodeId = tunnel.nodeId,
                                nodeName = host.name,
                                localUrl = tunnel.localUrl,
                                activate = true,
                            )
                            refreshSpaces()
                            onHostsChanged()
                            Toast.makeText(context, "已通过 Mesh 切换到：${host.name}", Toast.LENGTH_SHORT).show()
                            scanAll(forceRefresh = false)
                        },
                        onFailure = {
                            Toast.makeText(context, it.message ?: "打开 Mesh 隧道失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                    busyKey = ""
                }
            }
        }
    }

    fun connectMeshPeer(peer: MeshNodeItem, meshBase: String) {
        busyKey = "mesh:${peer.nodeId}"
        scope.launch {
            LocalMeshClient.openTunnel(meshBase, peer.nodeId).fold(
                onSuccess = { tunnel ->
                    ServerEndpointStore.upsertMeshTunnelEndpoint(
                        context = context,
                        nodeId = tunnel.nodeId,
                        nodeName = peer.name,
                        localUrl = tunnel.localUrl,
                        activate = true,
                    ).onSuccess {
                        refreshSpaces()
                        onHostsChanged()
                        Toast.makeText(context, "已通过 Mesh 切换到：${peer.name}", Toast.LENGTH_SHORT).show()
                        scanAll(forceRefresh = false)
                    }.onFailure { err ->
                        Toast.makeText(context, err.message ?: "保存隧道地址失败", Toast.LENGTH_SHORT).show()
                    }
                },
                onFailure = { err ->
                    Toast.makeText(context, "开启 ${peer.name} 隧道失败：${err.message ?: "未知错误"}", Toast.LENGTH_SHORT).show()
                },
            )
            busyKey = ""
        }
    }

    fun pingPeer(peer: MeshNodeItem, meshBase: String) {
        busyKey = "ping:${peer.nodeId}"
        scope.launch {
            LocalMeshClient.pingNode(meshBase, peer.nodeId).fold(
                onSuccess = { res ->
                    pingResults = pingResults + (peer.nodeId to res)
                    Toast.makeText(context, "${peer.name}：${res.pathLabel} ${res.rttMs} ms", Toast.LENGTH_SHORT).show()
                },
                onFailure = { err ->
                    Toast.makeText(context, "${peer.name} Ping 失败：${err.message ?: "超时"}", Toast.LENGTH_SHORT).show()
                },
            )
            busyKey = ""
        }
    }

    fun isEntryActiveRemote(entry: UnifiedDeviceEntry): Boolean {
        val active = activeRemoteSession?.takeIf { it.isActive } ?: return false
        return active.spec.matchesDevice(
            controlDeviceId = entry.controlDevice?.id,
            directBaseUrl = entry.directBaseUrl,
            name = entry.name,
        )
    }

    fun launchRemoteControl(entry: UnifiedDeviceEntry) {
        if (isEntryActiveRemote(entry)) {
            RemoteDesktopActivity.resumeActive(context)
            return
        }
        // 1) If target is another phone, stream via active host `/ws` bridge
        if (entry.isPhone && entry.controlDevice != null) {
            RemoteDesktopActivity.launch(
                context = context,
                device = entry.controlDevice,
                linkLabel = "手机桥接",
            )
            return
        }

        // 2) Direct LAN URL (fastest zero-hop path, e.g. same Wi-Fi/EasyTier PC)
        val lanDirect = entry.directBaseUrl.takeIf { url ->
            url.isNotBlank() && !url.contains("127.0.0.1") && !url.contains("localhost")
        }
        if (lanDirect != null) {
            RemoteDesktopActivity.launchDirect(
                context = context,
                deviceId = "local",
                deviceName = entry.name,
                isPhone = false,
                hostPlatform = entry.controlDevice?.hostPlatform
                    ?: entry.meshPeer?.os
                    ?: entry.discoveredHost?.os
                    ?: "",
                h264Supported = entry.controlDevice?.h264Supported ?: true,
                overrideBaseUrl = lanDirect,
                linkLabel = entry.directLinkLabel.ifBlank { "局域网直连" },
            )
            return
        }

        // 3) Direct local Mesh tunnel on phone (avoids relaying through an intermediate server!)
        val peer = entry.meshPeer
        if (peer != null && peer.online && localMeshReady && localMeshBase.isNotBlank() && peer.nodeId != meshSelfNodeId) {
            busyKey = "remote:${entry.key}"
            scope.launch {
                LocalMeshClient.openTunnel(localMeshBase, peer.nodeId).fold(
                    onSuccess = { tunnel ->
                        RemoteDesktopActivity.launchDirect(
                            context = context,
                            deviceId = "local",
                            deviceName = entry.name,
                            isPhone = false,
                            hostPlatform = entry.controlDevice?.hostPlatform ?: peer.os,
                            h264Supported = entry.controlDevice?.h264Supported ?: true,
                            overrideBaseUrl = tunnel.localUrl,
                            linkLabel = "Mesh 直连",
                        )
                    },
                    onFailure = { err ->
                        if (entry.controlDevice != null) {
                            RemoteDesktopActivity.launch(
                                context = context,
                                device = entry.controlDevice,
                                linkLabel = "主机代理",
                            )
                        } else {
                            Toast.makeText(context, "直连远控失败：${err.message ?: "请先检查网络"}", Toast.LENGTH_SHORT).show()
                        }
                    },
                )
                busyKey = ""
            }
            return
        }

        // 4) Direct saved localhost/tunnel URL (e.g. saved Mesh tunnel endpoint)
        if (entry.directBaseUrl.isNotBlank()) {
            RemoteDesktopActivity.launchDirect(
                context = context,
                deviceId = "local",
                deviceName = entry.name,
                isPhone = false,
                hostPlatform = entry.controlDevice?.hostPlatform ?: entry.meshPeer?.os ?: "",
                h264Supported = entry.controlDevice?.h264Supported ?: true,
                overrideBaseUrl = entry.directBaseUrl,
                linkLabel = entry.directLinkLabel.ifBlank { "直连" },
            )
            return
        }

        // 5) Fallback: stream via active Workbench host `/api/control/devices/{id}/screen/stream`
        val ctrl = entry.controlDevice
        if (ctrl != null) {
            RemoteDesktopActivity.launch(
                context = context,
                device = ctrl,
                linkLabel = if (ctrl.isLocal) "当前主机" else "主机代理",
            )
        } else {
            Toast.makeText(context, "该设备暂不支持远程操控", Toast.LENGTH_SHORT).show()
        }
    }

    fun launchVoiceControl(entry: UnifiedDeviceEntry) {
        val targetId = entry.controlDevice?.id?.takeIf { it.isNotBlank() }
            ?: entry.meshPeer?.name?.takeIf { it.isNotBlank() }
            ?: entry.name
        val targetName = entry.controlDevice?.name?.takeIf { it.isNotBlank() }
            ?: entry.meshPeer?.name?.takeIf { it.isNotBlank() }
            ?: entry.name
        voiceControlTarget = Triple(targetId, targetName, entry.isPhone)
    }

    fun handleScannedHostQr(raw: String) {
        if (pairingBusy) return
        pairingBusy = true
        scope.launch {
            redeemHostPairingInput(context = context, rawInput = raw).fold(
                onSuccess = { (hostName, _) ->
                    pairingBusy = false
                    refreshSpaces()
                    onHostsChanged()
                    val toastText = if (parseAstmoraMeshGroupInput(raw) != null) {
                        "已扫码加入账号分组「$hostName」"
                    } else {
                        "已配对并切换到主机：$hostName"
                    }
                    Toast.makeText(context, toastText, Toast.LENGTH_SHORT).show()
                    scope.launch { scanAll(forceRefresh = true) }
                },
                onFailure = { err ->
                    pairingBusy = false
                    Toast.makeText(context, err.message ?: "扫码配对失败", Toast.LENGTH_SHORT).show()
                },
            )
        }
    }

    val launchHostCameraScan = rememberQrScanner(
        prompt = "扫描电脑端 Astmora 配对二维码",
        onScanned = ::handleScannedHostQr,
    )
    val launchHostAlbumScan = rememberAlbumQrPicker(onScanned = ::handleScannedHostQr)

    LaunchedEffect(serverConfigRevision) {
        refreshSpaces()
        refreshRemoteSources(forceRefresh = false)
    }
    LaunchedEffect(Unit) {
        scanAll(forceRefresh = false)
    }

    // Build ONE unified, deduplicated list across all 5 sources
    val unifiedEntries = remember(
        spaces,
        probes,
        probeUrls,
        discovered,
        controlDevices,
        registeredDevices,
        meshPeers,
        meshSelfNodeId,
        localMeshBase,
        localMeshReady,
        pingResults,
        scanning,
        myDeviceId,
    ) {
        val entries = ArrayList<UnifiedDeviceEntry>()
        val usedCtrlIds = HashSet<String>()
        val usedDiscIds = HashSet<String>()
        val usedMeshIds = HashSet<String>()
        val usedRegIds = HashSet<String>()
        val onlineMeshNames = meshPeers.filter { it.online }.map { normDeviceKey(it.name) }.toSet()

        val activeMeshBase = if (localMeshReady && localMeshBase.isNotBlank()) {
            localMeshBase
        } else {
            ServerEndpointStore.activeBaseUrl(context).trim().trimEnd('/')
        }

        // 1. Saved Host Spaces (starting with active host)
        for (space in spaces) {
            val probe = probes[space.key]
            val route = space.endpoints.firstOrNull { it.enabled } ?: space.endpoints.firstOrNull()
            val strippedMeshId = space.daemonId.removePrefix("mesh:")
            val spaceNorm = normDeviceKey(space.name)

            val matchedDisc = discovered.firstOrNull { d ->
                d.daemonId !in usedDiscIds && (
                    d.daemonId == space.daemonId ||
                        (d.meshNodeId.isNotBlank() && d.meshNodeId == strippedMeshId) ||
                        (route != null && d.baseUrl.equals(route.baseUrl, ignoreCase = true)) ||
                        (spaceNorm.isNotBlank() && normDeviceKey(d.name) == spaceNorm)
                    )
            }?.also { usedDiscIds.add(it.daemonId) }

            val matchedCtrl = controlDevices.firstOrNull { c ->
                c.id !in usedCtrlIds && (
                    c.id == space.daemonId ||
                        c.id == strippedMeshId ||
                        (space.active && c.isLocal) ||
                        (matchedDisc != null && (c.id == matchedDisc.meshNodeId || c.id == matchedDisc.daemonId)) ||
                        (spaceNorm.isNotBlank() && normDeviceKey(c.name) == spaceNorm)
                    )
            }?.also { usedCtrlIds.add(it.id) }

            val matchedPeer = meshPeers.firstOrNull { p ->
                p.nodeId !in usedMeshIds && (
                    p.nodeId == strippedMeshId ||
                        (matchedCtrl != null && p.nodeId == matchedCtrl.id) ||
                        (matchedDisc != null && p.nodeId == matchedDisc.meshNodeId) ||
                        (spaceNorm.isNotBlank() && normDeviceKey(p.name) == spaceNorm && (p.online || spaceNorm !in onlineMeshNames))
                    )
            }?.also { usedMeshIds.add(it.nodeId) }

            val matchedRegCandidates = registeredDevices.filter { r ->
                r.id !in usedRegIds && (
                    r.id == space.daemonId ||
                        r.id.removePrefix("mesh:") == strippedMeshId ||
                        (matchedCtrl != null && (r.id == matchedCtrl.id || r.id.removePrefix("mesh:") == matchedCtrl.id)) ||
                        (matchedPeer != null && (r.id == matchedPeer.nodeId || r.id.removePrefix("mesh:") == matchedPeer.nodeId))
                    )
            }
            matchedRegCandidates.forEach { usedRegIds.add(it.id) }
            val matchedReg = matchedRegCandidates.firstOrNull { !it.kind.equals("mesh", ignoreCase = true) && !it.id.startsWith("mesh:") }
                ?: matchedRegCandidates.firstOrNull()

            val isOnline = probe?.reachable == true ||
                matchedCtrl?.online == true ||
                matchedPeer?.online == true ||
                matchedDisc != null
            val ping = matchedPeer?.let { pingResults[it.nodeId] }
            val osTag = platformLabel(
                matchedCtrl?.hostPlatform?.ifBlank { matchedPeer?.os ?: matchedDisc?.os ?: "" }
                    ?: matchedPeer?.os ?: matchedDisc?.os ?: "",
                isPhone = matchedCtrl?.isPhone == true,
                isWeb = false,
            )
            val routeTag = when {
                space.daemonId == LOCAL_ROOT_DAEMON_ID -> "本机内核"
                matchedDisc?.source == HostDiscoverySource.Lan -> "局域网"
                space.daemonId.startsWith("mesh:") || matchedPeer != null -> "Mesh"
                route != null -> route.kind.label
                else -> ""
            }
            val rawAddrText = route?.baseUrl?.removePrefix("http://")?.removePrefix("https://").orEmpty()
            val addrText = formatSpaceSubtitleAddr(space, rawAddrText)
            val subtitleParts = buildList {
                if (osTag.isNotBlank()) add(osTag)
                if (matchedCtrl?.h264Supported == true) add("H.264")
                if (routeTag.isNotBlank()) add(routeTag)
                if (ping != null) add("${ping.pathLabel} ${ping.rttMs}ms")
                if (addrText.isNotBlank()) add(addrText)
            }
            val statusBadge = when {
                space.active -> "当前主机"
                probe == null && scanning -> "检测中"
                probe?.reachable == true -> "在线 · ${probe.latencyMs}ms"
                isOnline -> "在线"
                else -> "离线"
            }

            val isLocalRoot = space.daemonId == LOCAL_ROOT_DAEMON_ID
            val reachableUrl = probeUrls[space.key].orEmpty()
            val discLanUrl = matchedDisc?.takeIf {
                it.source == HostDiscoverySource.Lan &&
                    it.baseUrl.isNotBlank() &&
                    (!it.requireAuth || ServerEndpointStore.tokenForUrl(it.baseUrl).isNotBlank())
            }?.baseUrl.orEmpty()
            val directUrl = when {
                isLocalRoot -> ""
                discLanUrl.isNotBlank() -> discLanUrl
                reachableUrl.isNotBlank() && (
                    reachableUrl.contains("127.0.0.1") ||
                        ServerEndpointStore.tokenForUrl(reachableUrl).isNotBlank() ||
                        space.active
                    ) -> reachableUrl
                else -> ""
            }
            val directLabel = when {
                discLanUrl.isNotBlank() -> "局域网直连"
                directUrl.contains("127.0.0.1") -> "Mesh 直连"
                directUrl.isNotBlank() -> "主机直连"
                else -> ""
            }

            entries.add(
                UnifiedDeviceEntry(
                    key = "space:${space.key}",
                    name = space.name,
                    isActiveHost = space.active,
                    isLocalRootHost = isLocalRoot,
                    isPhone = matchedCtrl?.isPhone == true,
                    online = isOnline,
                    probeReachable = probe?.reachable,
                    latencyMs = ping?.rttMs ?: probe?.latencyMs ?: 0L,
                    statusBadge = statusBadge,
                    subtitle = subtitleParts.joinToString(" · "),
                    directBaseUrl = directUrl,
                    directLinkLabel = directLabel,
                    savedSpace = space,
                    discoveredHost = matchedDisc,
                    meshPeer = matchedPeer,
                    meshApiBase = if (localMeshReady && localMeshBase.isNotBlank()) localMeshBase else "",
                    controlDevice = matchedCtrl,
                    registeredDevice = matchedReg,
                ),
            )
        }

        // 2. Remaining Control Devices (e.g. DESKTOP-SK8HL3A, workstation, Xiaomi 2206122SC)
        for (ctrl in controlDevices) {
            if (ctrl.id in usedCtrlIds) continue
            usedCtrlIds.add(ctrl.id)
            val ctrlNorm = normDeviceKey(ctrl.name)

            val matchedDisc = discovered.firstOrNull { d ->
                d.daemonId !in usedDiscIds && (
                    d.daemonId == ctrl.id ||
                        d.meshNodeId == ctrl.id ||
                        (ctrlNorm.isNotBlank() && normDeviceKey(d.name) == ctrlNorm)
                    )
            }?.also { usedDiscIds.add(it.daemonId) }

            val matchedPeer = meshPeers.firstOrNull { p ->
                p.nodeId !in usedMeshIds && (
                    p.nodeId == ctrl.id ||
                        (ctrlNorm.isNotBlank() && normDeviceKey(p.name) == ctrlNorm && (p.online || ctrlNorm !in onlineMeshNames))
                    )
            }?.also { usedMeshIds.add(it.nodeId) }

            val matchedRegCandidates = registeredDevices.filter { r ->
                r.id !in usedRegIds && (
                    r.id == ctrl.id ||
                        r.id.removePrefix("mesh:") == ctrl.id ||
                        (matchedPeer != null && (r.id == matchedPeer.nodeId || r.id.removePrefix("mesh:") == matchedPeer.nodeId))
                    )
            }
            matchedRegCandidates.forEach { usedRegIds.add(it.id) }
            val matchedReg = matchedRegCandidates.firstOrNull { !it.kind.equals("mesh", ignoreCase = true) && !it.id.startsWith("mesh:") }
                ?: matchedRegCandidates.firstOrNull()

            val isThisPhone = ctrl.id == myDeviceId
            val ping = matchedPeer?.let { pingResults[it.nodeId] }
            val osTag = platformLabel(ctrl.hostPlatform.ifBlank { matchedPeer?.os.orEmpty() }, ctrl.isPhone, false)
            val subtitleParts = buildList {
                if (osTag.isNotBlank()) add(osTag)
                if (ctrl.h264Supported) add("H.264 硬件串流")
                else if (ctrl.isPhone) add("隔离屏 · OCR · 远控")
                if (matchedDisc?.source == HostDiscoverySource.Lan) add("局域网")
                else if (matchedPeer != null) add("Mesh 组网")
                if (ping != null) add("${ping.pathLabel} ${ping.rttMs}ms")
                if (!matchedDisc?.baseUrl.isNullOrBlank()) {
                    add(matchedDisc!!.baseUrl.removePrefix("http://").removePrefix("https://"))
                }
            }
            val badge = when {
                isThisPhone -> "本机"
                ctrl.requiresApproval && ctrl.online -> "跨组 · 需确认"
                ctrl.online && matchedDisc != null && matchedDisc.latencyMs > 0 -> "在线 · ${matchedDisc.latencyMs}ms"
                ctrl.online -> "在线"
                else -> "离线"
            }

            val discDirectUrl = matchedDisc?.takeIf {
                !ctrl.isPhone &&
                    it.source == HostDiscoverySource.Lan &&
                    it.baseUrl.isNotBlank() &&
                    (!it.requireAuth || ServerEndpointStore.tokenForUrl(it.baseUrl).isNotBlank())
            }?.baseUrl.orEmpty()

            entries.add(
                UnifiedDeviceEntry(
                    key = "ctrl:${ctrl.id}",
                    name = ctrl.name,
                    isThisPhone = isThisPhone,
                    isPhone = ctrl.isPhone,
                    online = ctrl.online,
                    statusBadge = badge,
                    subtitle = subtitleParts.joinToString(" · "),
                    directBaseUrl = discDirectUrl,
                    directLinkLabel = if (discDirectUrl.isNotBlank()) "局域网直连" else "",
                    discoveredHost = matchedDisc,
                    meshPeer = matchedPeer,
                    meshApiBase = if (localMeshReady && localMeshBase.isNotBlank()) localMeshBase else activeMeshBase,
                    controlDevice = ctrl,
                    registeredDevice = matchedReg,
                ),
            )
        }

        // 3. Remaining Discovered LAN / Mesh Hosts
        for (host in discovered) {
            if (host.daemonId in usedDiscIds) continue
            usedDiscIds.add(host.daemonId)
            val hostNorm = normDeviceKey(host.name)
            val matchedPeer = meshPeers.firstOrNull { p ->
                p.nodeId !in usedMeshIds && (
                    (host.meshNodeId.isNotBlank() && p.nodeId == host.meshNodeId) ||
                        (hostNorm.isNotBlank() && normDeviceKey(p.name) == hostNorm)
                    )
            }?.also { usedMeshIds.add(it.nodeId) }

            val needsPair = host.requireAuth &&
                ServerEndpointStore.deviceTokenForDaemon(context, host.daemonId).isBlank()
            val subtitleParts = buildList {
                add(host.source.label)
                if (host.os.isNotBlank()) add(platformLabel(host.os, false, false).ifBlank { host.os })
                if (host.baseUrl.isNotBlank()) add(host.baseUrl.removePrefix("http://").removePrefix("https://"))
            }
            val canDirectDisc = host.source == HostDiscoverySource.Lan &&
                host.baseUrl.isNotBlank() &&
                !needsPair
            entries.add(
                UnifiedDeviceEntry(
                    key = "disc:${host.daemonId}",
                    name = host.name,
                    online = true,
                    latencyMs = host.latencyMs,
                    statusBadge = when {
                        needsPair -> "需配对"
                        host.latencyMs > 0 -> "发现 · ${host.latencyMs}ms"
                        else -> "新发现"
                    },
                    subtitle = subtitleParts.joinToString(" · "),
                    directBaseUrl = if (canDirectDisc) host.baseUrl else "",
                    directLinkLabel = if (canDirectDisc) "局域网直连" else "",
                    discoveredHost = host,
                    meshPeer = matchedPeer,
                    meshApiBase = if (localMeshReady && localMeshBase.isNotBlank()) localMeshBase else "",
                ),
            )
        }

        // 4. Remaining Mesh Peers (skip self & stale offline duplicates of already-shown online nodes)
        val existingOnlineNames = entries.filter { it.online }.map { normDeviceKey(it.name) }.toSet()
        for (peer in meshPeers) {
            if (peer.nodeId in usedMeshIds) continue
            if (meshSelfNodeId.isNotBlank() && peer.nodeId == meshSelfNodeId) continue
            val pNorm = normDeviceKey(peer.name)
            if (!peer.online && pNorm.isNotBlank() && (pNorm in existingOnlineNames || pNorm in onlineMeshNames)) {
                continue
            }
            usedMeshIds.add(peer.nodeId)
            val matchedRegCandidates = registeredDevices.filter { r ->
                r.id !in usedRegIds && (r.id == peer.nodeId || r.id.removePrefix("mesh:") == peer.nodeId)
            }
            matchedRegCandidates.forEach { usedRegIds.add(it.id) }
            val matchedReg = matchedRegCandidates.firstOrNull { !it.kind.equals("mesh", ignoreCase = true) && !it.id.startsWith("mesh:") }
            val ping = pingResults[peer.nodeId]
            val rel = if (peer.relation == "self") "同主人设备" else "跨端授权"
            val sys = listOf(peer.os, peer.arch).filter { it.isNotBlank() }.joinToString("/")
            val subtitleParts = buildList {
                add("Mesh 组网")
                add(rel)
                if (sys.isNotBlank()) add(sys)
                if (ping != null) add("${ping.pathLabel} ${ping.rttMs}ms")
            }
            entries.add(
                UnifiedDeviceEntry(
                    key = "mesh:${peer.nodeId}",
                    name = peer.name,
                    online = peer.online,
                    statusBadge = if (peer.online) "组网在线" else "离线",
                    subtitle = subtitleParts.joinToString(" · "),
                    meshPeer = peer,
                    meshApiBase = if (localMeshReady && localMeshBase.isNotBlank()) localMeshBase else activeMeshBase,
                    registeredDevice = matchedReg,
                ),
            )
        }

        // 5. Remaining Connected Multi-Device Clients (phones / computers / web browsers)
        val allShownOnlineNames = entries.filter { it.online }.map { normDeviceKey(it.name) }.toSet()
        for (reg in registeredDevices) {
            if (reg.id in usedRegIds) continue
            val strippedRegId = reg.id.removePrefix("mesh:")
            val isMeshReg = reg.kind.equals("mesh", ignoreCase = true) || reg.id.startsWith("mesh:")
            if (isMeshReg && (
                    strippedRegId in usedMeshIds ||
                        strippedRegId in usedCtrlIds ||
                        (meshSelfNodeId.isNotBlank() && strippedRegId == meshSelfNodeId)
                    )
            ) {
                usedRegIds.add(reg.id)
                continue
            }
            val isWeb = reg.kind.equals("web", ignoreCase = true) || reg.kind == "网页"
            val isPhone = reg.kind.equals("android", ignoreCase = true) ||
                reg.kind.equals("phone", ignoreCase = true) ||
                reg.kind == "手机"
            val regNorm = normDeviceKey(reg.name)
            if (!reg.online && !isWeb && regNorm.isNotBlank() && regNorm in allShownOnlineNames) {
                usedRegIds.add(reg.id)
                continue
            }
            usedRegIds.add(reg.id)
            val isThisPhone = reg.id == myDeviceId
            val subtitleParts = buildList {
                add(
                    when {
                        isPhone -> "Android 手机"
                        isWeb -> "网页端"
                        isMeshReg -> "Mesh 组网"
                        else -> "终端设备"
                    },
                )
                if (reg.online) {
                    add(if (reg.connections > 1) "${reg.connections} 个连接" else "在线")
                } else {
                    add("离线")
                }
            }
            entries.add(
                UnifiedDeviceEntry(
                    key = "reg:${reg.id}",
                    name = reg.name.ifBlank { reg.id },
                    isThisPhone = isThisPhone,
                    isPhone = isPhone,
                    isWeb = isWeb,
                    online = reg.online,
                    statusBadge = when {
                        isThisPhone -> "本机"
                        reg.online -> "在线"
                        else -> "离线"
                    },
                    subtitle = subtitleParts.joinToString(" · "),
                    registeredDevice = reg,
                ),
            )
        }

        entries.sortedWith(
            compareByDescending<UnifiedDeviceEntry> { it.isActiveHost }
                .thenByDescending { it.online }
                .thenByDescending { it.canRemoteControl }
                .thenByDescending { it.savedSpace != null }
                .thenBy { it.isWeb }
                .thenBy { it.isThisPhone }
                .thenBy { it.name.lowercase() },
        )
    }

    val primaryEntries = unifiedEntries.filter { entry ->
        entry.isActiveHost ||
            entry.savedSpace != null ||
            entry.discoveredHost != null ||
            (entry.online && !entry.isWeb)
    }
    val secondaryEntries = unifiedEntries.filter { it !in primaryEntries }
    val onlineCount = unifiedEntries.count { it.online && !it.isWeb }

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            // Unified Header + Quick Pair Actions
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 13.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(modifier = Modifier.weight(1f).padding(end = 10.dp)) {
                        Text(
                            text = "我的设备与主机 ($onlineCount 在线)",
                            color = colors.foreground,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = "已保存、局域网发现、Mesh 组网、远程操控与多端设备统一展示",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(top = 2.dp),
                        )
                    }
                    SmallButton(
                        label = if (scanning || refreshingAll) "扫描中…" else "刷新",
                        enabled = !scanning && !refreshingAll,
                    ) {
                        scope.launch { scanAll(forceRefresh = true) }
                    }
                }
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    TextButton(label = if (pairingBusy) "配对中…" else "扫码配对", enabled = !pairingBusy) {
                        launchHostCameraScan()
                    }
                    TextButton(label = "相册识别", enabled = !pairingBusy) {
                        launchHostAlbumScan()
                    }
                    TextButton(label = "配对码 / 链接", enabled = !pairingBusy) {
                        pairImportOpen = true
                    }
                }
            }

            Box(
                modifier = Modifier
                    .padding(horizontal = 14.dp)
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.72f)),
            )

            if (primaryEntries.isEmpty()) {
                Text(
                    text = if (scanning || !scannedOnce) {
                        "正在扫描局域网、Mesh 组网与在线设备…"
                    } else {
                        "暂未发现可用设备。可点上方「扫码配对」或「配对码 / 链接」添加电脑。"
                    },
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 14.dp),
                )
            }

            primaryEntries.forEach { entry ->
                val remoteActive = isEntryActiveRemote(entry)
                UnifiedDeviceRowView(
                    entry = entry,
                    busy = busyKey.isNotEmpty(),
                    isRemoteSessionActive = remoteActive,
                    meshSelfNodeId = meshSelfNodeId,
                    canRemoveSpace = entry.savedSpace != null && spaces.size > 1,
                    canOpenMeshTunnel = localMeshReady && localMeshBase.isNotBlank(),
                    onRemoteControl = { launchRemoteControl(entry) },
                    onVoiceControl = { launchVoiceControl(entry) },
                    onDisconnectRemote = { RemoteControlSessionManager.disconnect(context) },
                    onSwitch = {
                        when {
                            entry.savedSpace != null -> switchToSpace(entry.savedSpace)
                            entry.discoveredHost != null -> connectDiscovered(entry.discoveredHost)
                            entry.meshPeer != null && localMeshReady && localMeshBase.isNotBlank() ->
                                connectMeshPeer(entry.meshPeer, localMeshBase)
                            else -> Toast.makeText(context, "跨网切换需开启本机内核 Mesh 组网", Toast.LENGTH_SHORT).show()
                        }
                    },
                    onPing = { peer ->
                        val base = entry.meshApiBase.ifBlank { ServerEndpointStore.activeBaseUrl(context) }
                        if (base.isNotBlank()) pingPeer(peer, base)
                    },
                    onRemoveSpace = { space ->
                        ServerEndpointStore.removeHostSpace(context, space.key)
                            .onSuccess {
                                refreshSpaces()
                                onHostsChanged()
                            }
                            .onFailure {
                                Toast.makeText(context, it.message ?: "至少保留一台主机", Toast.LENGTH_SHORT).show()
                            }
                    },
                    onRenameEntry = { target ->
                        renameTarget = target
                        renameDraft = target.name
                    },
                    onForgetReg = { reg ->
                        scope.launch {
                            WorkbenchApi.forgetDevice(reg.id).fold(
                                onSuccess = { refreshRemoteSources(forceRefresh = false) },
                                onFailure = { Toast.makeText(context, it.message ?: "移除失败", Toast.LENGTH_SHORT).show() },
                            )
                        }
                    },
                )
            }

            // Collapsible Secondary Devices (Offline peers & browser tabs)
            if (secondaryEntries.isNotEmpty()) {
                Box(
                    modifier = Modifier
                        .padding(horizontal = 14.dp)
                        .fillMaxWidth()
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.58f)),
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { secondaryExpanded = !secondaryExpanded }
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                ) {
                    Text(
                        text = "离线与网页终端 (${secondaryEntries.size})",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = if (secondaryExpanded) "收起" else "展开",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                }
                if (secondaryExpanded) {
                    val visibleSecondary = secondaryEntries.take(25)
                    visibleSecondary.forEach { entry ->
                        val remoteActive = isEntryActiveRemote(entry)
                        UnifiedDeviceRowView(
                            entry = entry,
                            busy = busyKey.isNotEmpty(),
                            isRemoteSessionActive = remoteActive,
                            meshSelfNodeId = meshSelfNodeId,
                            canRemoveSpace = false,
                            canOpenMeshTunnel = localMeshReady && localMeshBase.isNotBlank(),
                            onRemoteControl = { launchRemoteControl(entry) },
                            onVoiceControl = { launchVoiceControl(entry) },
                            onDisconnectRemote = { RemoteControlSessionManager.disconnect(context) },
                            onSwitch = {},
                            onPing = { peer ->
                                val base = entry.meshApiBase.ifBlank { ServerEndpointStore.activeBaseUrl(context) }
                                if (base.isNotBlank()) pingPeer(peer, base)
                            },
                            onRemoveSpace = {},
                            onRenameEntry = { target ->
                                renameTarget = target
                                renameDraft = target.name
                            },
                            onForgetReg = { reg ->
                                scope.launch {
                                    WorkbenchApi.forgetDevice(reg.id).fold(
                                        onSuccess = { refreshRemoteSources(forceRefresh = false) },
                                        onFailure = { Toast.makeText(context, it.message ?: "移除失败", Toast.LENGTH_SHORT).show() },
                                    )
                                }
                            },
                        )
                    }
                    if (secondaryEntries.size > visibleSecondary.size) {
                        Text(
                            text = "已展示前 ${visibleSecondary.size} 条，另有 ${secondaryEntries.size - visibleSecondary.size} 条更早的离线网页记录已折叠",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                        )
                    }
                }
            }
        }
    }

    pairTarget?.let { target ->
        PairUriImportDialog(
            context = context,
            target = target,
            onDismiss = { pairTarget = null },
            onPaired = {
                pairTarget = null
                refreshSpaces()
                onHostsChanged()
                Toast.makeText(context, "已配对并切换到：${target.name}", Toast.LENGTH_SHORT).show()
                scope.launch { scanAll(forceRefresh = true) }
            },
        )
    }

    if (pairImportOpen) {
        PairUriImportDialog(
            context = context,
            onDismiss = { pairImportOpen = false },
            onPaired = {
                pairImportOpen = false
                refreshSpaces()
                onHostsChanged()
                Toast.makeText(context, "已添加并切换主机", Toast.LENGTH_SHORT).show()
                scope.launch { scanAll(forceRefresh = true) }
            },
        )
    }

    renameTarget?.let { entry ->
        AlertDialog(
            onDismissRequest = { renameTarget = null },
            containerColor = colors.card,
            title = { Text("重命名设备", color = colors.foreground, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                BasicTextField(
                    value = renameDraft,
                    onValueChange = { if (it.length <= 64) renameDraft = it },
                    singleLine = true,
                    textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(40.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                        .padding(horizontal = 10.dp, vertical = 10.dp),
                )
            },
            confirmButton = {
                SmallButton(label = "保存", enabled = renameDraft.trim().isNotEmpty()) {
                    val nextName = renameDraft.trim()
                    renameTarget = null
                    scope.launch {
                        val meshBase = entry.meshApiBase.ifBlank { localMeshBase }
                        val meshNodeId = entry.meshPeer?.nodeId?.takeIf { it.isNotBlank() }
                            ?: entry.registeredDevice?.id?.takeIf { it.startsWith("mesh:") }?.removePrefix("mesh:")
                            ?: if (entry.isThisPhone && meshSelfNodeId.isNotBlank()) meshSelfNodeId else null
                        val result: Result<Unit> = when {
                            meshNodeId != null && meshBase.isNotBlank() -> {
                                LocalMeshClient.renameMeshNode(meshBase, meshNodeId, nextName).map { Unit }
                            }
                            entry.registeredDevice != null -> {
                                WorkbenchApi.renameDevice(entry.registeredDevice.id, nextName)
                            }
                            entry.isThisPhone && meshBase.isNotBlank() -> {
                                LocalMeshClient.renameSelfDevice(meshBase, nextName).map { Unit }
                            }
                            else -> Result.failure(IllegalStateException("当前设备暂不支持改名"))
                        }
                        result.fold(
                            onSuccess = {
                                Toast.makeText(context, "已重命名为「$nextName」", Toast.LENGTH_SHORT).show()
                                refreshRemoteSources(forceRefresh = true)
                                onHostsChanged()
                            },
                            onFailure = { Toast.makeText(context, it.message ?: "改名失败", Toast.LENGTH_SHORT).show() },
                        )
                    }
                }
            },
            dismissButton = {
                TextButton("取消") { renameTarget = null }
            },
        )
    }

    voiceControlTarget?.let { (devId, devName, isPhone) ->
        MeshLiveControlSheet(
            context = context,
            initialDeviceId = devId,
            initialDeviceName = devName,
            initialIsPhone = isPhone,
            onDismiss = { voiceControlTarget = null },
        )
    }
}

@Composable
private fun UnifiedDeviceRowView(
    entry: UnifiedDeviceEntry,
    busy: Boolean,
    isRemoteSessionActive: Boolean = false,
    meshSelfNodeId: String,
    canRemoveSpace: Boolean,
    canOpenMeshTunnel: Boolean,
    onRemoteControl: () -> Unit,
    onVoiceControl: () -> Unit = {},
    onDisconnectRemote: () -> Unit = {},
    onSwitch: () -> Unit,
    onPing: (MeshNodeItem) -> Unit,
    onRemoveSpace: (ServerHostSpace) -> Unit,
    onRenameEntry: (UnifiedDeviceEntry) -> Unit,
    onForgetReg: (RegisteredDevice) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var menuOpen by remember(entry.key) { mutableStateOf(false) }

    val dotColor = when {
        isRemoteSessionActive -> colors.statusOnline
        entry.online -> colors.statusOnline
        entry.probeReachable == false -> colors.destructive
        else -> colors.mutedForeground.copy(alpha = 0.5f)
    }
    val canSwitchDirectly = !entry.isActiveHost && (
        entry.savedSpace != null ||
            entry.discoveredHost != null ||
            (entry.meshPeer != null && entry.meshPeer.online && canOpenMeshTunnel)
        )
    val pingablePeer = entry.meshPeer?.takeIf { it.nodeId != meshSelfNodeId }
    val canVoiceControl = !entry.isThisPhone &&
        !entry.isLocalRootHost &&
        !entry.isWeb &&
        (entry.online || entry.canRemoteControl)
    val canRenameEntry = entry.registeredDevice != null ||
        (entry.meshPeer != null && (entry.meshPeer.nodeId == meshSelfNodeId || entry.meshPeer.relation == "self")) ||
        (entry.isThisPhone && entry.meshApiBase.isNotBlank())
    val hasOverflowMenu = isRemoteSessionActive ||
        canVoiceControl ||
        canRemoveSpace ||
        canSwitchDirectly ||
        pingablePeer != null ||
        canRenameEntry

    val rowClick: (() -> Unit)? = when {
        isRemoteSessionActive -> onRemoteControl
        canSwitchDirectly -> onSwitch
        entry.canRemoteControl -> onRemoteControl
        else -> null
    }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .background(if (entry.isActiveHost) colors.brand.copy(alpha = 0.06f) else Color.Transparent)
            .clickable(enabled = rowClick != null && !busy) { rowClick?.invoke() }
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(9.dp)
                .clip(CircleShape)
                .background(dotColor),
        )
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = entry.name,
                    color = colors.foreground,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (isRemoteSessionActive) {
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.statusOnline.copy(alpha = 0.16f))
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    ) {
                        Text(
                            text = "后台远控",
                            color = colors.statusOnline,
                            fontSize = 10.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                        )
                    }
                } else if (entry.statusBadge.isNotBlank()) {
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(
                                if (entry.isActiveHost || entry.isThisPhone) {
                                    colors.brand.copy(alpha = 0.16f)
                                } else {
                                    colors.muted
                                },
                            )
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    ) {
                        Text(
                            text = entry.statusBadge,
                            color = if (entry.isActiveHost || entry.isThisPhone) {
                                colors.brandBright
                            } else {
                                colors.mutedForeground
                            },
                            fontSize = 10.5.sp,
                            fontWeight = if (entry.isActiveHost) FontWeight.SemiBold else FontWeight.Normal,
                            maxLines = 1,
                        )
                    }
                }
            }
            if (entry.subtitle.isNotBlank()) {
                Text(
                    text = entry.subtitle,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (canVoiceControl) {
                TonalPillButton(
                    label = "声控",
                    enabled = !busy,
                    onClick = onVoiceControl,
                )
            }
            if (isRemoteSessionActive) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(30.dp)
                        .clip(RoundedCornerShape(7.dp))
                        .background(colors.statusOnline)
                        .clickable(enabled = !busy) { onRemoteControl() }
                        .padding(horizontal = 10.dp),
                ) {
                    Text(
                        text = "恢复",
                        color = Color.White,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            } else if (entry.canRemoteControl) {
                if (canSwitchDirectly) {
                    SmallButton(
                        label = if (entry.savedSpace != null) "切换" else "接入",
                        enabled = !busy,
                        onClick = onSwitch,
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(30.dp)
                        .clip(RoundedCornerShape(7.dp))
                        .background(colors.foreground)
                        .clickable(enabled = !busy) { onRemoteControl() }
                        .padding(horizontal = 10.dp),
                ) {
                    Text(
                        text = if (entry.requiresControlApproval) "请求远控" else "远控",
                        color = colors.background,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            } else if (canSwitchDirectly) {
                SmallButton(
                    label = if (entry.savedSpace != null) "切换" else "接入",
                    enabled = !busy,
                    onClick = onSwitch,
                )
            }

            if (hasOverflowMenu) {
                Box {
                    TextButton("···") { menuOpen = true }
                    WorkbenchPopoverMenu(expanded = menuOpen, onDismiss = { menuOpen = false }) {
                        if (canVoiceControl) {
                            ThemedMenuItem(label = "语音遥控", selected = false, brand = true) {
                                menuOpen = false
                                onVoiceControl()
                            }
                        }
                        if (isRemoteSessionActive) {
                            ThemedMenuItem(label = "恢复全屏远控", selected = false, brand = true) {
                                menuOpen = false
                                onRemoteControl()
                            }
                            ThemedMenuItem(label = "断开后台远控", selected = false, brand = false) {
                                menuOpen = false
                                onDisconnectRemote()
                            }
                        } else if (entry.canRemoteControl) {
                            ThemedMenuItem(label = "远程操控画面", selected = false, brand = true) {
                                menuOpen = false
                                onRemoteControl()
                            }
                        }
                        if (canSwitchDirectly) {
                            ThemedMenuItem(
                                label = if (entry.savedSpace != null) "切换到此主机" else "接入此主机",
                                selected = false,
                                brand = !entry.canRemoteControl,
                            ) {
                                menuOpen = false
                                onSwitch()
                            }
                        }
                        pingablePeer?.let { peer ->
                            ThemedMenuItem(label = "Ping 测速") {
                                menuOpen = false
                                onPing(peer)
                            }
                        }
                        if (canRenameEntry) {
                            ThemedMenuItem(label = "重命名") {
                                menuOpen = false
                                onRenameEntry(entry)
                            }
                        }
                        entry.registeredDevice?.let { reg ->
                            if (!reg.online) {
                                ThemedMenuItem(label = "忘掉记录") {
                                    menuOpen = false
                                    onForgetReg(reg)
                                }
                            }
                        }
                        if (canRemoveSpace && entry.savedSpace != null) {
                            ThemedMenuItem(label = "移除主机") {
                                menuOpen = false
                                onRemoveSpace(entry.savedSpace)
                            }
                        }
                    }
                }
            }
        }
    }
}
