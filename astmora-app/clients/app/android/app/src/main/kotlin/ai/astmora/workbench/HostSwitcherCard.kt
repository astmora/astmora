package ai.astmora.workbench

import android.content.Context
import android.widget.Toast
import androidx.compose.foundation.background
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
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

/**
 * 主机切换：列出已保存的主机空间 + 自动发现（局域网 UDP 广播 / 端口扫描 / Mesh 组网）的主机，
 * 点按即可切换。取代旧的「服务端地址」手动填写列表。
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun HostSwitcherCard(
    context: Context,
    serverConfigRevision: Int = 0,
    onHostsChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var spaces by remember { mutableStateOf(ServerEndpointStore.hostSpaces(context)) }
    var probes by remember { mutableStateOf<Map<String, ServerEndpointProbe>>(emptyMap()) }
    val discovered by HostDiscoveryCache.hosts.collectAsState()
    val scanning by HostDiscoveryCache.scanning.collectAsState()
    var scannedOnce by remember { mutableStateOf(HostDiscoveryCache.hasResult) }
    var connectingKey by remember { mutableStateOf("") }
    var pairingBusy by remember { mutableStateOf(false) }
    var pairTarget by remember { mutableStateOf<DiscoveredHost?>(null) }
    var pairImportOpen by remember { mutableStateOf(false) }

    fun refreshSpaces() {
        spaces = ServerEndpointStore.hostSpaces(context)
    }

    suspend fun probeSaved() {
        val current = ServerEndpointStore.hostSpaces(context)
        spaces = current
        probes = coroutineScope {
            current.map { space ->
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
    }

    suspend fun scan() {
        val found = HostDiscoveryCache.refresh(context)
        // Self-heal saved hosts whose LAN IP changed: merge newly seen routes without switching.
        var healed = false
        val savedIds = ServerEndpointStore.hostSpaces(context).map { it.daemonId }.toSet()
        for (host in found) {
            if (host.source != HostDiscoverySource.Lan || host.daemonId !in savedIds) continue
            val known = ServerEndpointStore.endpoints(context).any { it.baseUrl.equals(host.baseUrl, ignoreCase = true) }
            if (!known) {
                ServerEndpointStore.upsertDiscoveredHost(context, host.daemonId, host.name, host.baseUrl, activate = false)
                healed = true
            }
        }
        scannedOnce = true
        if (healed) {
            refreshSpaces()
            onHostsChanged()
        }
        probeSaved()
    }

    fun switchToSpace(space: ServerHostSpace) {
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
                        scope.launch { probeSaved() }
                    }
                    .onFailure {
                        Toast.makeText(context, it.message ?: "切换失败", Toast.LENGTH_SHORT).show()
                    }
            }
            HostDiscoverySource.Mesh -> {
                connectingKey = host.daemonId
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
                            probeSaved()
                        },
                        onFailure = {
                            Toast.makeText(context, it.message ?: "打开 Mesh 隧道失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                    connectingKey = ""
                }
            }
        }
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
                    Toast.makeText(context, "已配对并切换到主机：$hostName", Toast.LENGTH_SHORT).show()
                    scope.launch { probeSaved() }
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

    LaunchedEffect(serverConfigRevision) { refreshSpaces() }
    LaunchedEffect(Unit) { scan() }

    val savedKeys = spaces.map { it.key }.toSet()
    val newHosts = discovered.filter { it.daemonId !in savedKeys }
    val lanSeen = discovered.filter { it.source == HostDiscoverySource.Lan }.map { it.daemonId }.toSet()

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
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
                            text = "主机切换",
                            color = colors.foreground,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = "自动发现局域网与 Mesh 组网中的 Astmora 主机，也支持扫码直接配对",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(top = 2.dp),
                        )
                    }
                    SmallButton(label = if (scanning) "发现中…" else "重新发现", enabled = !scanning) {
                        scope.launch { scan() }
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

            HostSectionHeader("我的主机", "${spaces.size} 台")
            spaces.forEach { space ->
                val probe = probes[space.key]
                val canRemove = spaces.size > 1
                val route = space.endpoints.firstOrNull { it.enabled } ?: space.endpoints.firstOrNull()
                val subtitle = buildString {
                    when {
                        space.daemonId.startsWith("mesh:") -> append("Mesh 组网")
                        space.daemonId == LOCAL_ROOT_DAEMON_ID -> append("本机内核")
                        route != null -> append(route.kind.label)
                    }
                    if (space.daemonId in lanSeen) append(" · 局域网已发现")
                    route?.baseUrl?.removePrefix("http://")?.removePrefix("https://")?.let {
                        if (isNotEmpty()) append(" · ")
                        append(it)
                    }
                }
                var menuOpen by remember(space.key) { mutableStateOf(false) }
                HostRow(
                    name = space.name,
                    subtitle = subtitle,
                    status = when {
                        space.active -> "当前主机"
                        probe == null -> if (scanning) "检测中" else ""
                        probe.reachable -> "在线 · ${probe.latencyMs} ms"
                        else -> "离线"
                    },
                    dotColor = when {
                        probe?.reachable == true -> colors.statusOnline
                        probe?.reachable == false -> colors.destructive
                        else -> colors.mutedForeground.copy(alpha = 0.6f)
                    },
                    highlighted = space.active,
                    onClick = if (space.active) null else ({ switchToSpace(space) }),
                ) {
                    if (canRemove) {
                        Box {
                            TextButton("···") { menuOpen = true }
                            WorkbenchPopoverMenu(expanded = menuOpen, onDismiss = { menuOpen = false }) {
                                if (!space.active) {
                                    ThemedMenuItem(label = "切换到此主机", selected = false, brand = true) {
                                        menuOpen = false
                                        switchToSpace(space)
                                    }
                                }
                                ThemedMenuItem(label = "移除主机") {
                                    menuOpen = false
                                    ServerEndpointStore.removeHostSpace(context, space.key)
                                        .onSuccess {
                                            refreshSpaces()
                                            onHostsChanged()
                                        }
                                        .onFailure {
                                            Toast.makeText(context, it.message ?: "至少保留一台主机", Toast.LENGTH_SHORT).show()
                                        }
                                }
                            }
                        }
                    }
                }
            }

            HostSectionHeader(
                "发现的主机",
                when {
                    scanning -> "扫描中…"
                    else -> "${newHosts.size} 台"
                },
            )
            if (newHosts.isEmpty()) {
                Text(
                    text = when {
                        scanning || !scannedOnce -> "正在扫描局域网与 Mesh 组网…"
                        else -> "未发现新的主机。请确认电脑端 Astmora 已启动并与手机处于同一 Wi-Fi；跨网主机可点「扫码配对」或「配对码 / 链接」添加。"
                    },
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                )
            }
            newHosts.forEach { host ->
                val busy = connectingKey == host.daemonId
                val subtitle = buildString {
                    append(host.source.label)
                    if (host.baseUrl.isNotBlank()) append(" · ").append(host.baseUrl.removePrefix("http://"))
                    if (host.os.isNotBlank()) append(" · ").append(host.os)
                }
                HostRow(
                    name = host.name,
                    subtitle = subtitle,
                    status = when {
                        busy -> "连接中…"
                        host.requireAuth && ServerEndpointStore.deviceTokenForDaemon(context, host.daemonId).isBlank() -> "需配对"
                        host.latencyMs > 0 -> "${host.latencyMs} ms"
                        else -> "在线"
                    },
                    dotColor = colors.statusOnline,
                    highlighted = false,
                    onClick = if (busy) null else ({ connectDiscovered(host) }),
                ) {
                    SmallButton(label = "切换", enabled = !busy) { connectDiscovered(host) }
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
                scope.launch { probeSaved() }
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
                scope.launch { probeSaved() }
            },
        )
    }
}

@Composable
private fun HostSectionHeader(title: String, trailing: String) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .padding(horizontal = 14.dp)
            .fillMaxWidth()
            .height(1.dp)
            .background(colors.border.copy(alpha = 0.72f)),
    )
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .padding(start = 14.dp, end = 14.dp, top = 10.dp, bottom = 4.dp),
    ) {
        Text(
            text = title,
            color = colors.mutedForeground,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
            modifier = Modifier.weight(1f),
        )
        Text(text = trailing, color = colors.mutedForeground, fontSize = 11.sp)
    }
}

@Composable
private fun HostRow(
    name: String,
    subtitle: String,
    status: String,
    dotColor: Color,
    highlighted: Boolean,
    onClick: (() -> Unit)?,
    trailing: @Composable () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .background(if (highlighted) colors.brand.copy(alpha = 0.06f) else Color.Transparent)
            .clickable(enabled = onClick != null) { onClick?.invoke() }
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
                    text = name,
                    color = colors.foreground,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (status.isNotBlank()) {
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(if (highlighted) colors.brand.copy(alpha = 0.16f) else colors.muted)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    ) {
                        Text(
                            text = status,
                            color = if (highlighted) colors.brandBright else colors.mutedForeground,
                            fontSize = 11.sp,
                            fontWeight = if (highlighted) FontWeight.SemiBold else FontWeight.Normal,
                            maxLines = 1,
                        )
                    }
                }
            }
            if (subtitle.isNotBlank()) {
                Text(
                    text = subtitle,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        trailing()
    }
}
