package ai.astmora.workbench

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import androidx.compose.runtime.Immutable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.SocketTimeoutException
import java.util.concurrent.TimeUnit

/** Must match `astmora-app/server/src/lan_discovery.rs`. */
const val HOST_DISCOVERY_UDP_PORT = 47820
const val HOST_DISCOVERY_PROBE = "ASTMORA_DISCOVER_V1"
private const val DEFAULT_DAEMON_HTTP_PORT = 8000

enum class HostDiscoverySource(val label: String) {
    Lan("局域网"),
    Mesh("Mesh 组网"),
}

@Immutable
data class DiscoveredHost(
    /** Daemon id for LAN hosts, `mesh:<nodeId>` for Mesh peers. */
    val daemonId: String,
    val name: String,
    val source: HostDiscoverySource,
    /** HTTP base URL for LAN hosts; empty for Mesh peers (a tunnel is opened on connect). */
    val baseUrl: String = "",
    val meshNodeId: String = "",
    val os: String = "",
    val version: String = "",
    val requireAuth: Boolean = false,
    val latencyMs: Long = 0L,
    /** Available ACP agent ids advertised by the host (shared-ACP matching). */
    val acpAgents: List<String> = emptyList(),
)

/** Host part (IP / hostname) of a LAN discovered host, empty for Mesh peers. */
internal fun DiscoveredHost.lanIp(): String = hostPartOf(baseUrl)

/** Strip scheme / port / brackets from `http://1.2.3.4:8000`, `1.2.3.4:5555`, `[fd00::1]:80`. */
internal fun hostPartOf(raw: String): String {
    var s = raw.trim().substringAfter("://").substringBefore('/')
    if (s.isEmpty()) return ""
    if (s.startsWith("[")) return s.substringAfter('[').substringBefore(']').lowercase()
    if (s.count { it == ':' } == 1) s = s.substringBefore(':')
    return s.lowercase()
}

/** Parse a UDP discovery reply / `/api/daemon/info` payload into a LAN host. */
internal fun parseDiscoveredLanHost(
    raw: String,
    senderIp: String,
    fallbackPort: Int = DEFAULT_DAEMON_HTTP_PORT,
    latencyMs: Long = 0L,
    requireServiceTag: Boolean = true,
): DiscoveredHost? {
    val obj = runCatching { discoveryJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: return null
    fun str(key: String) = (obj[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()
    if (requireServiceTag && str("service") != "astmora") return null
    val daemonId = str("daemon_id")
    if (daemonId.isEmpty()) return null
    val acpAgents = (obj["acp_agents"] as? kotlinx.serialization.json.JsonArray).orEmpty().mapNotNull { el ->
        when (el) {
            is JsonPrimitive -> el.contentOrNull?.trim()
            is JsonObject -> (el["id"] as? JsonPrimitive)?.contentOrNull?.trim()
                ?.takeIf { (el["available"] as? JsonPrimitive)?.booleanOrNull != false }
            else -> null
        }?.takeIf { it.isNotEmpty() }
    }.distinct()
    val port = (obj["port"] as? JsonPrimitive)?.intOrNull?.takeIf { it in 1..65535 } ?: fallbackPort
    val host = senderIp.trim().removePrefix("/")
    if (host.isEmpty()) return null
    val authority = if (host.contains(':')) "[$host]:$port" else "$host:$port"
    val baseUrl = normalizeServerBaseUrl("http://$authority") ?: return null
    return DiscoveredHost(
        daemonId = daemonId,
        name = str("name").ifBlank { daemonId.take(12) },
        source = HostDiscoverySource.Lan,
        baseUrl = baseUrl,
        meshNodeId = str("node_id"),
        os = str("os"),
        version = str("version"),
        requireAuth = (obj["require_remote_auth"] as? JsonPrimitive)?.booleanOrNull ?: false,
        latencyMs = latencyMs,
        acpAgents = acpAgents,
    )
}

/** Hosts of the /24 around [localIp] (bounded scan window even on larger subnets), excluding self. */
internal fun subnetScanTargets(localIp: String): List<String> {
    val parts = localIp.trim().split('.')
    if (parts.size != 4) return emptyList()
    val octets = parts.map { it.toIntOrNull() ?: return emptyList() }
    if (octets.any { it !in 0..255 }) return emptyList()
    val prefix = "${octets[0]}.${octets[1]}.${octets[2]}"
    return (1..254).filter { it != octets[3] }.map { "$prefix.$it" }
}

/** Directed broadcast address for an IPv4 [ip] with the given [prefixLength]. */
internal fun ipv4BroadcastAddress(ip: String, prefixLength: Int): String? {
    if (prefixLength !in 8..30) return null
    val parts = ip.trim().split('.').map { it.toIntOrNull() ?: return null }
    if (parts.size != 4 || parts.any { it !in 0..255 }) return null
    val value = parts.fold(0L) { acc, b -> (acc shl 8) or b.toLong() }
    val mask = (0xFFFFFFFFL shl (32 - prefixLength)) and 0xFFFFFFFFL
    val bcast = (value and mask) or (mask.inv() and 0xFFFFFFFFL)
    return listOf(24, 16, 8, 0).joinToString(".") { ((bcast shr it) and 0xFF).toString() }
}

/**
 * Dedupe by daemon id (lowest-latency route wins, missing node id / ACP list filled from the other
 * replies), drop Mesh peers that are the same machine as a LAN host, LAN first then by name.
 */
internal fun mergeDiscoveredHosts(hosts: List<DiscoveredHost>): List<DiscoveredHost> {
    val byId = hosts.groupBy { it.daemonId }.map { (_, group) ->
        val best = group.minBy { if (it.latencyMs > 0) it.latencyMs else Long.MAX_VALUE }
        best.copy(
            meshNodeId = best.meshNodeId.ifBlank { group.firstNotNullOfOrNull { it.meshNodeId.ifBlank { null } }.orEmpty() },
            acpAgents = best.acpAgents.ifEmpty { group.firstOrNull { it.acpAgents.isNotEmpty() }?.acpAgents.orEmpty() },
        )
    }
    val lanNodeIds = byId.filter { it.source == HostDiscoverySource.Lan && it.meshNodeId.isNotBlank() }
        .map { it.meshNodeId }.toSet()
    return byId
        .filterNot { it.source == HostDiscoverySource.Mesh && it.meshNodeId in lanNodeIds }
        .sortedWith(compareBy<DiscoveredHost> { it.source.ordinal }.thenBy { it.name.lowercase() })
}

private fun normalizeHostName(raw: String): String =
    raw.trim().lowercase().removeSuffix(".local").removeSuffix(".lan").replace(Regex("[\\s_]+"), "-")

/**
 * Match a shared-ACP work client (device connected to the current host) to an auto-discovered host:
 * Mesh node id first, then LAN IP, then an unambiguous hostname match.
 */
internal fun matchDiscoveredHost(client: WorkClient, hosts: List<DiscoveredHost>): DiscoveredHost? {
    if (hosts.isEmpty()) return null
    val nodeId = client.meshNodeId.trim()
    if (nodeId.isNotEmpty()) {
        hosts.firstOrNull { it.meshNodeId == nodeId }?.let { return it }
    }
    val ip = hostPartOf(client.address)
    if (ip.isNotEmpty()) {
        hosts.firstOrNull { it.source == HostDiscoverySource.Lan && it.lanIp() == ip }?.let { return it }
    }
    val name = normalizeHostName(client.name)
    if (name.isNotEmpty()) {
        val byName = hosts.filter { normalizeHostName(it.name) == name }
        if (byName.size == 1) return byName.first()
    }
    return null
}

/** Human label for where a matched peer lives, e.g. `局域网 · 12 ms` / `Mesh 组网`. */
internal fun discoveredRouteLabel(host: DiscoveredHost): String = when (host.source) {
    HostDiscoverySource.Lan -> if (host.latencyMs > 0) "局域网 · ${host.latencyMs} ms" else "局域网"
    HostDiscoverySource.Mesh -> "Mesh 组网"
}

/** Lower is better: LAN (by latency) < Mesh < not discovered. */
internal fun discoveredRouteRank(host: DiscoveredHost?): Long = when {
    host == null -> Long.MAX_VALUE
    host.source == HostDiscoverySource.Lan -> host.latencyMs.coerceAtLeast(1L)
    else -> 1_000_000L
}

/**
 * Discovered hosts that advertise ACP agents but are not connected to the current host as a
 * shared-ACP device (so their compute is not usable yet). Excludes the current host itself.
 */
internal fun unsharedAcpHosts(
    hosts: List<DiscoveredHost>,
    clients: List<WorkClient>,
    currentDaemonId: String,
): List<DiscoveredHost> {
    val matched = clients.mapNotNull { matchDiscoveredHost(it, hosts)?.daemonId }.toSet()
    return hosts.filter { host ->
        host.acpAgents.isNotEmpty() && host.daemonId !in matched &&
            (currentDaemonId.isBlank() || host.daemonId != currentDaemonId)
    }
}

/** Process-wide cache so settings, the ACP picker and other screens share one discovery result. */
internal object HostDiscoveryCache {
    private const val STALE_MS = 90_000L
    private val _hosts = kotlinx.coroutines.flow.MutableStateFlow<List<DiscoveredHost>>(emptyList())
    val hosts: kotlinx.coroutines.flow.StateFlow<List<DiscoveredHost>> = _hosts
    private val _scanning = kotlinx.coroutines.flow.MutableStateFlow(false)
    val scanning: kotlinx.coroutines.flow.StateFlow<Boolean> = _scanning
    private val mutex = kotlinx.coroutines.sync.Mutex()

    @Volatile
    private var updatedAt = 0L

    val hasResult: Boolean get() = updatedAt > 0L

    suspend fun refresh(context: Context): List<DiscoveredHost> {
        if (mutex.isLocked) {
            // Another screen is already scanning: wait for it instead of starting a second scan.
            mutex.withLock { }
            return _hosts.value
        }
        return mutex.withLock {
            _scanning.value = true
            try {
                val found = runCatching { HostDiscovery.discover(context) }.getOrDefault(_hosts.value)
                _hosts.value = found
                updatedAt = System.currentTimeMillis()
                found
            } finally {
                _scanning.value = false
            }
        }
    }

    suspend fun refreshIfStale(context: Context): List<DiscoveredHost> =
        if (System.currentTimeMillis() - updatedAt > STALE_MS) refresh(context) else _hosts.value
}

private val discoveryJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

internal object HostDiscovery {
    private val scanClient = OkHttpClient.Builder()
        .connectTimeout(450, TimeUnit.MILLISECONDS)
        .readTimeout(1200, TimeUnit.MILLISECONDS)
        .callTimeout(1800, TimeUnit.MILLISECONDS)
        .retryOnConnectionFailure(false)
        .build()

    private data class LocalIpv4(val address: String, val prefixLength: Int)

    /** Discover Astmora hosts via UDP broadcast, a bounded LAN port scan and Mesh peers. */
    suspend fun discover(context: Context): List<DiscoveredHost> = coroutineScope {
        val local = localIpv4(context)
        val udp = async(Dispatchers.IO) { local?.let { udpBroadcast(it) }.orEmpty() }
        val scan = async(Dispatchers.IO) { local?.let { subnetScan(it.address) }.orEmpty() }
        val mesh = async(Dispatchers.IO) { meshPeers() }
        val selfIps = setOfNotNull(local?.address)
        val lan = (udp.await() + scan.await()).filterNot { host ->
            selfIps.any { ip -> host.baseUrl.contains("://$ip:") }
        }
        mergeDiscoveredHosts(lan + mesh.await())
    }

    private fun localIpv4(context: Context): LocalIpv4? {
        val cm = context.applicationContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return null
        return runCatching {
            val networks = listOfNotNull(cm.activeNetwork) + cm.allNetworks.toList()
            for (network in networks.distinct()) {
                val caps = cm.getNetworkCapabilities(network) ?: continue
                val isLan = caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
                if (!isLan) continue
                val link = cm.getLinkProperties(network) ?: continue
                val v4 = link.linkAddresses.firstOrNull {
                    val addr = it.address
                    addr is Inet4Address && !addr.isLoopbackAddress && !addr.isLinkLocalAddress
                } ?: continue
                return@runCatching LocalIpv4(v4.address.hostAddress.orEmpty(), v4.prefixLength)
            }
            null
        }.getOrNull()
    }

    private suspend fun udpBroadcast(local: LocalIpv4): List<DiscoveredHost> = withContext(Dispatchers.IO) {
        val found = mutableListOf<DiscoveredHost>()
        runCatching {
            DatagramSocket().use { socket ->
                socket.broadcast = true
                socket.soTimeout = 250
                val payload = HOST_DISCOVERY_PROBE.toByteArray(Charsets.UTF_8)
                val targets = listOfNotNull(
                    "255.255.255.255",
                    ipv4BroadcastAddress(local.address, local.prefixLength),
                ).distinct()
                val started = System.nanoTime()
                // Send twice to tolerate a dropped packet on busy Wi-Fi.
                repeat(2) {
                    for (target in targets) {
                        runCatching {
                            socket.send(
                                DatagramPacket(payload, payload.size, InetAddress.getByName(target), HOST_DISCOVERY_UDP_PORT),
                            )
                        }
                    }
                }
                val deadline = System.currentTimeMillis() + 1500
                val buf = ByteArray(2048)
                while (System.currentTimeMillis() < deadline) {
                    val packet = DatagramPacket(buf, buf.size)
                    try {
                        socket.receive(packet)
                    } catch (_: SocketTimeoutException) {
                        continue
                    }
                    val text = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                    val ms = ((System.nanoTime() - started) / 1_000_000L).coerceAtLeast(1L)
                    parseDiscoveredLanHost(text, packet.address.hostAddress.orEmpty(), latencyMs = ms)
                        ?.let { found.add(it) }
                }
            }
        }
        found
    }

    private suspend fun subnetScan(localIp: String): List<DiscoveredHost> = coroutineScope {
        val gate = Semaphore(48)
        subnetScanTargets(localIp).map { ip ->
            async(Dispatchers.IO) {
                gate.withPermit { probeDaemonInfo(ip, DEFAULT_DAEMON_HTTP_PORT) }
            }
        }.awaitAll().filterNotNull()
    }

    private fun probeDaemonInfo(ip: String, port: Int): DiscoveredHost? {
        val started = System.nanoTime()
        return runCatching {
            val request = Request.Builder()
                .url("http://$ip:$port/api/daemon/info")
                .header("accept", "application/json")
                .get()
                .build()
            scanClient.newCall(request).execute().use { resp ->
                if (!resp.isSuccessful) return@use null
                val body = resp.body.string()
                val ms = ((System.nanoTime() - started) / 1_000_000L).coerceAtLeast(1L)
                parseDiscoveredLanHost(body, ip, fallbackPort = port, latencyMs = ms, requireServiceTag = false)
                    // /api/daemon/info reports the bound port; the port we reached is authoritative.
                    ?.let { it.copy(baseUrl = normalizeServerBaseUrl("http://$ip:$port") ?: it.baseUrl) }
            }
        }.getOrNull()
    }

    private suspend fun meshPeers(): List<DiscoveredHost> {
        return withTimeoutOrNull(4000) {
            val base = LocalMeshClient.resolveLocalBaseUrl()
            val status = LocalMeshClient.fetchStatus(base).getOrNull() ?: return@withTimeoutOrNull emptyList()
            if (status.status != "ready") return@withTimeoutOrNull emptyList()
            LocalMeshClient.listNodes(base).getOrNull().orEmpty()
                .filter { peer ->
                    peer.nodeId != status.nodeId && peer.online &&
                        (peer.relation == "self" || peer.scopes.contains("workbench"))
                }
                .map { peer ->
                    DiscoveredHost(
                        daemonId = "mesh:${peer.nodeId}",
                        name = peer.name,
                        source = HostDiscoverySource.Mesh,
                        meshNodeId = peer.nodeId,
                        os = peer.os,
                    )
                }
        }.orEmpty()
    }
}
