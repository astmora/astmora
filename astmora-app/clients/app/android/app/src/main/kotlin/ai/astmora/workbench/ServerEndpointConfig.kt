package ai.astmora.workbench

import android.content.Context
import android.content.SharedPreferences
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import androidx.compose.runtime.Immutable
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.net.URLDecoder
import java.net.URLEncoder
import java.util.Base64
import java.util.Locale
import java.util.UUID

enum class ServerNetworkKind(val storageValue: String, val label: String) {
    Lan("lan", "局域网"),
    Public("public", "公网");

    companion object {
        fun fromStorage(value: String?): ServerNetworkKind? {
            val normalized = value?.trim().orEmpty()
            return entries.firstOrNull { it.storageValue.equals(normalized, ignoreCase = true) }
        }
    }
}

@Immutable
data class ServerEndpoint(
    val id: String,
    val label: String = "",
    val baseUrl: String,
    val kind: ServerNetworkKind,
    val enabled: Boolean = true,
    val daemonId: String = "",
    val daemonName: String = "",
    val deviceToken: String = "",
)

const val MANUAL_SPACE_KEY = "__manual__"

fun ServerEndpoint.spaceKey(): String = daemonId.trim().ifEmpty { MANUAL_SPACE_KEY }

private val REPEATED_MESH_SUFFIX_REGEX = Regex("""(?:\s*[\(（]\s*mesh\s*[\)）])+\s*$""", RegexOption.IGNORE_CASE)

internal fun sanitizeHostDisplayName(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return ""
    return trimmed.replace(REPEATED_MESH_SUFFIX_REGEX, "").trim()
}

@Immutable
data class ServerHostSpace(
    val key: String,
    val daemonId: String,
    val name: String,
    val endpoints: List<ServerEndpoint>,
    val active: Boolean,
)

fun groupEndpointsByHostSpace(
    endpoints: List<ServerEndpoint>,
    activeBaseUrl: String,
): List<ServerHostSpace> {
    if (endpoints.isEmpty()) return emptyList()
    val grouped = linkedMapOf<String, MutableList<ServerEndpoint>>()
    for (ep in endpoints) {
        grouped.getOrPut(ep.spaceKey()) { mutableListOf() }.add(ep)
    }
    val activeNorm = normalizeServerBaseUrl(activeBaseUrl).orEmpty()
    return grouped.entries.map { (key, list) ->
        val daemonId = if (key == MANUAL_SPACE_KEY) "" else key
        val rawName = if (daemonId.isNotEmpty()) {
            list.firstNotNullOfOrNull { it.daemonName.trim().ifBlank { null } }
                ?: list.firstNotNullOfOrNull { ep ->
                    val lbl = ep.label.trim()
                    if (lbl.isBlank()) null else lbl.substringBefore(" (").ifBlank { lbl }
                }
                ?: daemonId
        } else {
            if (list.size == 1) {
                list.first().label.trim().ifBlank { "默认服务器" }
            } else {
                "自定义服务器"
            }
        }
        val name = sanitizeHostDisplayName(rawName).ifBlank { rawName.trim() }
        val active = activeNorm.isNotEmpty() && list.any {
            it.enabled && it.baseUrl.equals(activeNorm, ignoreCase = true)
        }
        ServerHostSpace(
            key = key,
            daemonId = daemonId,
            name = name,
            endpoints = list,
            active = active,
        )
    }
}

@Immutable
data class ParsedAstmoraPairingUri(
    val daemonId: String,
    val name: String,
    val code: String,
    val urls: List<String>,
)

@Immutable
data class PairedEndpointInput(
    val url: String,
    val kind: String = "",
    val label: String = "",
)

@Immutable
data class ServerEndpointProbe(
    val reachable: Boolean,
    val latencyMs: Long = 0L,
    val message: String = "",
    val checkedAt: String = "",
)

fun normalizeServerBaseUrl(raw: String, defaultPort: Int = 8000): String? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    if (trimmed.any { it.isWhitespace() || it.code < 0x20 || it.code == 0x7F }) return null

    val lower = trimmed.lowercase(Locale.US)
    val schemeIndex = trimmed.indexOf("://")
    val hasHttpScheme = lower.startsWith("http://") || lower.startsWith("https://")
    val hasWsScheme = lower.startsWith("ws://") || lower.startsWith("wss://")
    if (schemeIndex >= 0 && !hasHttpScheme && !hasWsScheme) return null

    var candidate = when {
        lower.startsWith("ws://") -> "http://" + trimmed.substring(5)
        lower.startsWith("wss://") -> "https://" + trimmed.substring(6)
        else -> trimmed
    }

    if (hasWsScheme) {
        candidate = stripTrailingWsSegment(candidate)
    } else if (!hasHttpScheme) {
        candidate = stripTrailingWsSegment(candidate.trimEnd('/'))
        if (candidate.isEmpty()) return null
        val slashIndex = candidate.indexOf('/')
        val authority = if (slashIndex >= 0) candidate.substring(0, slashIndex) else candidate
        val pathPart = if (slashIndex >= 0) candidate.substring(slashIndex) else ""
        val formattedAuthority = ensureAuthorityPort(authority, defaultPort, allowDefaultPort = pathPart.isEmpty())
            ?: return null
        candidate = "http://$formattedAuthority$pathPart"
    }

    val parsed = candidate.toHttpUrlOrNull() ?: return null
    if (parsed.username.isNotEmpty() || parsed.password.isNotEmpty()) return null
    if (parsed.query != null || parsed.fragment != null) return null

    val host = if (parsed.host.contains(':')) "[${parsed.host}]" else parsed.host
    val defaultSchemePort = HttpUrl.defaultPort(parsed.scheme)
    val portSuffix = if (parsed.port != defaultSchemePort) ":${parsed.port}" else ""
    val cleanPath = parsed.encodedPath.trimEnd('/')
    return "${parsed.scheme}://$host$portSuffix$cleanPath"
}

private fun stripTrailingWsSegment(value: String): String {
    val noTrailingSlash = value.trimEnd('/')
    return if (noTrailingSlash.endsWith("/ws", ignoreCase = true)) {
        noTrailingSlash.dropLast(3).trimEnd('/')
    } else {
        noTrailingSlash
    }
}

private fun ensureAuthorityPort(
    authority: String,
    defaultPort: Int,
    allowDefaultPort: Boolean,
): String? {
    if (authority.isEmpty() || authority.contains('@')) return null
    if (authority.startsWith("[")) {
        val closeBracket = authority.indexOf(']')
        if (closeBracket <= 1) return null
        val after = authority.substring(closeBracket + 1)
        return when {
            after.isEmpty() -> if (allowDefaultPort) "$authority:$defaultPort" else authority
            after.startsWith(":") -> authority
            else -> null
        }
    }
    val colonCount = authority.count { it == ':' }
    return when {
        colonCount == 0 -> if (allowDefaultPort) "$authority:$defaultPort" else authority
        colonCount == 1 -> authority
        else -> if (allowDefaultPort) "[$authority]:$defaultPort" else "[$authority]"
    }
}

fun websocketUrlForBase(baseUrl: String): String {
    val normalized = normalizeServerBaseUrl(baseUrl) ?: baseUrl.trim().trimEnd('/')
    val wsBase = when {
        normalized.startsWith("https://", ignoreCase = true) -> "wss://" + normalized.substring(8)
        normalized.startsWith("http://", ignoreCase = true) -> "ws://" + normalized.substring(7)
        normalized.startsWith("wss://", ignoreCase = true) ||
            normalized.startsWith("ws://", ignoreCase = true) -> normalized
        else -> "ws://$normalized"
    }.trimEnd('/')
    return if (wsBase.endsWith("/ws", ignoreCase = true)) wsBase else "$wsBase/ws"
}

fun websocketUrlWithToken(baseUrl: String, deviceToken: String): String {
    val wsUrl = websocketUrlForBase(baseUrl)
    val token = deviceToken.trim()
    if (token.isEmpty()) return wsUrl
    val encoded = URLEncoder.encode(token, "UTF-8")
    val sep = if (wsUrl.contains('?')) '&' else '?'
    return "$wsUrl${sep}token=$encoded"
}

fun httpBaseFromWebSocketUrl(wsUrl: String): String? {
    val stripped = wsUrl.substringBefore('#').substringBefore('?')
    return normalizeServerBaseUrl(stripped)
}

fun parseAstmoraPairingUri(raw: String): ParsedAstmoraPairingUri? {
    val trimmed = raw.trim()
    if (!trimmed.startsWith("astmora://pair?", ignoreCase = true)) return null
    val query = trimmed.substring("astmora://pair?".length)
    val params = mutableMapOf<String, String>()
    for (pair in query.split('&')) {
        if (pair.isEmpty()) continue
        val eqIdx = pair.indexOf('=')
        if (eqIdx <= 0) continue
        val key = runCatching { URLDecoder.decode(pair.substring(0, eqIdx), "UTF-8") }
            .getOrNull()?.lowercase(Locale.US) ?: continue
        val value = runCatching { URLDecoder.decode(pair.substring(eqIdx + 1), "UTF-8") }
            .getOrNull() ?: continue
        params[key] = value
    }
    val daemonId = params["id"].orEmpty().trim()
    val code = params["code"].orEmpty().trim()
    val urlsB64 = params["urls"].orEmpty().trim()
    if (daemonId.isEmpty() || code.isEmpty() || urlsB64.isEmpty()) return null

    val decodedJson = runCatching {
        val bytes = Base64.getUrlDecoder().decode(urlsB64)
        String(bytes, Charsets.UTF_8)
    }.getOrNull() ?: return null

    val rawUrls = runCatching {
        endpointJson.decodeFromString<List<String>>(decodedJson)
    }.getOrNull() ?: return null

    val normalizedUrls = mutableListOf<String>()
    val seen = hashSetOf<String>()
    for (candidate in rawUrls) {
        val norm = normalizeServerBaseUrl(candidate) ?: continue
        if (seen.add(norm.lowercase(Locale.US))) {
            normalizedUrls.add(norm)
        }
    }
    if (normalizedUrls.isEmpty()) return null

    val name = params["name"].orEmpty().trim().ifEmpty { daemonId }
    return ParsedAstmoraPairingUri(
        daemonId = daemonId,
        name = name,
        code = code,
        urls = normalizedUrls,
    )
}

fun isAstmoraMeshPairUri(raw: String): Boolean =
    raw.trim().startsWith("astmora://mesh-pair?", ignoreCase = true)

@Immutable
data class ParsedMeshGroupInvite(
    val code: String,
    val hubUrl: String = "",
)

fun isAstmoraMeshGroupUri(raw: String): Boolean =
    raw.trim().startsWith("astmora://mesh-group?", ignoreCase = true)

/**
 * Parses either an `astmora://mesh-group?code=MG-...&hub=...` QR deep-link
 * or a bare `MG-...` fixed account-group invite code.
 */
fun parseAstmoraMeshGroupInput(raw: String): ParsedMeshGroupInvite? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    if (isAstmoraMeshGroupUri(trimmed)) {
        val query = trimmed.substring("astmora://mesh-group?".length)
        var code = ""
        var hub = ""
        for (pair in query.split('&')) {
            val eqIdx = pair.indexOf('=')
            if (eqIdx <= 0) continue
            val k = runCatching { URLDecoder.decode(pair.substring(0, eqIdx), "UTF-8") }
                .getOrNull()?.lowercase(Locale.US) ?: continue
            val v = runCatching { URLDecoder.decode(pair.substring(eqIdx + 1), "UTF-8") }
                .getOrNull().orEmpty().trim()
            if (v.isEmpty()) continue
            when (k) {
                "code", "invite" -> code = v.uppercase(Locale.US)
                "hub", "hub_url" -> hub = v.trimEnd('/')
            }
        }
        if (!code.startsWith("MG-") || code.length < 6) return null
        return ParsedMeshGroupInvite(code = code, hubUrl = hub)
    }
    val upper = trimmed.uppercase(Locale.US)
    if (upper.startsWith("MG-") && upper.length >= 6 && upper.none { it.isWhitespace() }) {
        return ParsedMeshGroupInvite(code = upper, hubUrl = "")
    }
    return null
}

fun extractMeshPairParam(raw: String, key: String): String {
    val trimmed = raw.trim()
    if (!isAstmoraMeshPairUri(trimmed)) return ""
    val query = trimmed.substring("astmora://mesh-pair?".length)
    for (pair in query.split('&')) {
        val eqIdx = pair.indexOf('=')
        if (eqIdx <= 0) continue
        val k = runCatching { URLDecoder.decode(pair.substring(0, eqIdx), "UTF-8") }
            .getOrNull()?.lowercase(Locale.US) ?: continue
        if (k == key.lowercase(Locale.US)) {
            return runCatching { URLDecoder.decode(pair.substring(eqIdx + 1), "UTF-8") }
                .getOrNull().orEmpty().trim()
        }
    }
    return ""
}

fun inferServerNetworkKind(rawOrBaseUrl: String): ServerNetworkKind {
    val parsedHost = normalizeServerBaseUrl(rawOrBaseUrl)
        ?.toHttpUrlOrNull()
        ?.host
        ?.lowercase(Locale.US)
    val rawCandidate = rawOrBaseUrl.trim()
        .substringAfter("://", rawOrBaseUrl.trim())
        .substringBefore('/')
        .lowercase(Locale.US)
    val host = (parsedHost ?: extractHostHeuristic(rawCandidate))
        .trim()
        .removePrefix("[")
        .removeSuffix("]")
    if (host.isEmpty()) return ServerNetworkKind.Public

    if (host == "localhost" || host == "10.0.2.2") return ServerNetworkKind.Lan
    if (host.endsWith(".local") || host.endsWith(".lan") ||
        host.endsWith(".internal") || host.endsWith(".home")
    ) {
        return ServerNetworkKind.Lan
    }
    if (host.contains(':')) {
        if (host == "::1" || host.startsWith("fe80:") ||
            host.startsWith("fc") || host.startsWith("fd")
        ) {
            return ServerNetworkKind.Lan
        }
        return ServerNetworkKind.Public
    }
    if (!host.contains('.')) return ServerNetworkKind.Lan

    val octets = parseIpv4Octets(host)
    if (octets != null) {
        val a = octets[0]
        val b = octets[1]
        if (a == 127 || a == 10) return ServerNetworkKind.Lan
        if (a == 192 && b == 168) return ServerNetworkKind.Lan
        if (a == 172 && b in 16..31) return ServerNetworkKind.Lan
        if (a == 169 && b == 254) return ServerNetworkKind.Lan
    }
    return ServerNetworkKind.Public
}

internal fun isLoopbackServerUrl(rawOrBaseUrl: String): Boolean {
    val parsedHost = normalizeServerBaseUrl(rawOrBaseUrl)
        ?.toHttpUrlOrNull()
        ?.host
        ?.lowercase(Locale.US)
        ?.trim('[', ']')
    val host = parsedHost ?: run {
        val raw = rawOrBaseUrl.trim()
            .substringAfter("://", rawOrBaseUrl.trim())
            .substringBefore('/')
        extractHostHeuristic(raw).lowercase(Locale.US).trim('[', ']')
    }
    if (host.isEmpty()) return false
    return host == "localhost" || host == "::1" || host.startsWith("127.")
}

private fun extractHostHeuristic(authority: String): String {
    if (authority.startsWith("[")) {
        val end = authority.indexOf(']')
        return if (end > 1) authority.substring(1, end) else authority
    }
    val colonCount = authority.count { it == ':' }
    return if (colonCount == 1) authority.substringBefore(':') else authority
}

private fun parseIpv4Octets(host: String): IntArray? {
    val parts = host.split('.')
    if (parts.size != 4) return null
    val out = IntArray(4)
    for (index in 0 until 4) {
        val number = parts[index].toIntOrNull() ?: return null
        if (number !in 0..255) return null
        out[index] = number
    }
    return out
}

internal fun resolveCandidateEndpoints(
    endpoints: List<ServerEndpoint>,
    activeBaseUrl: String,
    activeOnLocalTransport: Boolean?,
    hasLocalTransport: Boolean,
    recentFailures: Map<String, Long>,
    nowMs: Long,
    cooldownMs: Long = 45_000L,
): List<ServerEndpoint> {
    val allEnabled = endpoints.filter { it.enabled }.ifEmpty { endpoints.take(1) }
    if (allEnabled.isEmpty()) return emptyList()

    val activeEndpoint = allEnabled.firstOrNull { it.baseUrl == activeBaseUrl }
    val enabled = if (activeEndpoint != null) {
        allEnabled.filter { it.spaceKey() == activeEndpoint.spaceKey() }
    } else {
        allEnabled
    }

    val isReachableWithoutLocal = { ep: ServerEndpoint ->
        ep.kind == ServerNetworkKind.Public || isLoopbackServerUrl(ep.baseUrl)
    }
    val hasMixedKinds = enabled.any(isReachableWithoutLocal) &&
        enabled.any { !isReachableWithoutLocal(it) }

    val baseOrdered = if (!hasLocalTransport && hasMixedKinds) {
        val preferred = enabled.filter(isReachableWithoutLocal) +
            enabled.filter { !isReachableWithoutLocal(it) }
        val activeIndex = preferred.indexOfFirst { it.baseUrl == activeBaseUrl }
        if (activeIndex > 0) {
            val active = preferred[activeIndex]
            if (isReachableWithoutLocal(active) || activeOnLocalTransport == false) {
                promoteIndex(preferred, activeIndex)
            } else {
                preferred
            }
        } else {
            preferred
        }
    } else {
        val activeIndex = enabled.indexOfFirst { it.baseUrl == activeBaseUrl }
        if (activeIndex > 0) {
            val shouldFailbackToLan = activeOnLocalTransport == false &&
                hasLocalTransport &&
                enabled.subList(0, activeIndex).any { it.kind == ServerNetworkKind.Lan }
            if (shouldFailbackToLan) {
                enabled
            } else {
                promoteIndex(enabled, activeIndex)
            }
        } else {
            enabled
        }
    }

    val healthy = mutableListOf<ServerEndpoint>()
    val coolingDown = mutableListOf<ServerEndpoint>()
    for (endpoint in baseOrdered) {
        val failedAt = recentFailures[endpoint.baseUrl]
        val inCooldown = failedAt != null && (nowMs - failedAt) in 0L until cooldownMs
        if (inCooldown) {
            coolingDown.add(endpoint)
        } else {
            healthy.add(endpoint)
        }
    }
    return if (healthy.isNotEmpty()) {
        healthy + coolingDown.sortedBy { recentFailures[it.baseUrl] ?: 0L }
    } else {
        baseOrdered
    }
}

private fun promoteIndex(list: List<ServerEndpoint>, index: Int): List<ServerEndpoint> {
    if (index <= 0 || index >= list.size) return list
    val out = ArrayList<ServerEndpoint>(list.size)
    out.add(list[index])
    for (i in list.indices) {
        if (i != index) out.add(list[i])
    }
    return out
}

@Serializable
private data class StoredEndpointDto(
    val id: String = "",
    val label: String = "",
    @SerialName("base_url") val baseUrl: String = "",
    val kind: String = "",
    val enabled: Boolean = true,
    @SerialName("daemon_id") val daemonId: String = "",
    @SerialName("daemon_name") val daemonName: String = "",
    @SerialName("device_token") val deviceToken: String = "",
)

private val endpointJson = Json {
    ignoreUnknownKeys = true
    encodeDefaults = true
    isLenient = true
}

internal fun serializeEndpointsJson(endpoints: List<ServerEndpoint>): String {
    val dtos = endpoints.map { endpoint ->
        StoredEndpointDto(
            id = endpoint.id,
            label = endpoint.label,
            baseUrl = endpoint.baseUrl,
            kind = endpoint.kind.storageValue,
            enabled = endpoint.enabled,
            daemonId = endpoint.daemonId,
            daemonName = endpoint.daemonName,
            deviceToken = endpoint.deviceToken,
        )
    }
    return endpointJson.encodeToString(dtos)
}

internal fun parseEndpointsJson(raw: String?): List<ServerEndpoint> {
    if (raw.isNullOrBlank()) return emptyList()
    val dtos = runCatching {
        endpointJson.decodeFromString<List<StoredEndpointDto>>(raw)
    }.getOrNull() ?: return emptyList()
    val parsed = mutableListOf<ServerEndpoint>()
    val seenUrls = hashSetOf<String>()
    dtos.forEachIndexed { index, dto ->
        val normalized = normalizeServerBaseUrl(dto.baseUrl) ?: return@forEachIndexed
        if (!seenUrls.add(normalized.lowercase(Locale.US))) return@forEachIndexed
        val id = dto.id.trim().ifBlank { "ep-$index" }
        val kind = ServerNetworkKind.fromStorage(dto.kind) ?: inferServerNetworkKind(normalized)
        parsed.add(
            ServerEndpoint(
                id = id,
                label = dto.label.trim(),
                baseUrl = normalized,
                kind = kind,
                enabled = dto.enabled,
                daemonId = dto.daemonId.trim(),
                daemonName = dto.daemonName.trim(),
                deviceToken = dto.deviceToken.trim(),
            ),
        )
    }
    return parsed
}

object ServerEndpointStore {
    private const val PREFERENCES = "astmora_workbench"
    private const val KEY_ENDPOINTS = "server_endpoints_v1"
    private const val KEY_ACTIVE_BASE_URL = "server_active_base_url_v1"
    private const val KEY_ACTIVE_ON_LOCAL = "server_active_on_local_v1"

    private val lock = Any()
    private val recentFailures = mutableMapOf<String, Long>()

    @Volatile
    private var preferences: SharedPreferences? = null

    @Volatile
    private var connectivity: ConnectivityManager? = null

    @JvmStatic
    fun init(context: Context) {
        val appContext = context.applicationContext ?: context
        if (preferences == null) {
            preferences = appContext.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
        }
        if (connectivity == null) {
            connectivity = appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        }
    }

    fun defaultEndpoint(): ServerEndpoint {
        val baseUrl = normalizeServerBaseUrl(BuildConfig.ASTMORA_API_BASE)
            ?: "http://127.0.0.1:8000"
        return ServerEndpoint(
            id = "default",
            label = "默认服务器",
            baseUrl = baseUrl,
            kind = inferServerNetworkKind(baseUrl),
            enabled = true,
        )
    }

    fun hasLocalOrVpnTransport(context: Context? = null): Boolean {
        if (context != null) init(context)
        val manager = connectivity ?: return true
        return runCatching {
            val network = manager.activeNetwork ?: return@runCatching false
            val caps = manager.getNetworkCapabilities(network) ?: return@runCatching true
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) ||
                caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
        }.getOrDefault(true)
    }

    fun endpoints(context: Context? = null): List<ServerEndpoint> {
        if (context != null) init(context)
        synchronized(lock) {
            return readEndpointsLocked()
        }
    }

    fun activeBaseUrl(context: Context? = null): String {
        if (context != null) init(context)
        synchronized(lock) {
            val list = readEndpointsLocked()
            val stored = readActiveBaseUrlLocked()
            if (stored.isNotEmpty() && list.any { it.enabled && it.baseUrl == stored }) {
                return stored
            }
            return candidateEndpointsLocked(list, context).firstOrNull()?.baseUrl
                ?: defaultEndpoint().baseUrl
        }
    }

    fun candidateEndpoints(context: Context? = null): List<ServerEndpoint> {
        if (context != null) init(context)
        synchronized(lock) {
            return candidateEndpointsLocked(readEndpointsLocked(), context)
        }
    }

    @JvmStatic
    fun candidateWebSocketUrls(context: Context? = null): List<String> =
        candidateEndpoints(context).map { websocketUrlWithToken(it.baseUrl, it.deviceToken) }

    fun tokenForUrl(urlOrBase: String): String {
        val stripped = urlOrBase.trim().substringBefore('#').substringBefore('?')
        val parsed = stripped.toHttpUrlOrNull()
        val originBase = if (parsed != null) {
            val host = if (parsed.host.contains(':')) "[${parsed.host}]" else parsed.host
            val defaultPort = HttpUrl.defaultPort(parsed.scheme)
            val portSuffix = if (parsed.port != defaultPort) ":${parsed.port}" else ""
            "${parsed.scheme}://$host$portSuffix"
        } else {
            httpBaseFromWebSocketUrl(stripped).orEmpty()
        }
        synchronized(lock) {
            val endpoints = readEndpointsLocked()
            return endpoints.firstOrNull { ep ->
                ep.deviceToken.isNotBlank() && (
                    (originBase.isNotEmpty() && ep.baseUrl.equals(originBase, ignoreCase = true)) ||
                        stripped.equals(ep.baseUrl, ignoreCase = true) ||
                        stripped.startsWith("${ep.baseUrl}/", ignoreCase = true)
                    )
            }?.deviceToken.orEmpty()
        }
    }

    fun upsertEndpoint(
        context: Context,
        id: String?,
        rawAddress: String,
        label: String,
        kind: ServerNetworkKind,
        enabled: Boolean = true,
    ): Result<List<ServerEndpoint>> {
        init(context)
        val normalized = normalizeServerBaseUrl(rawAddress)
            ?: return Result.failure(IllegalArgumentException("地址格式不正确"))
        val cleanLabel = label.trim()
        synchronized(lock) {
            val current = readEndpointsLocked()
            if (current.any { it.id != id && it.baseUrl.equals(normalized, ignoreCase = true) }) {
                return Result.failure(IllegalArgumentException("列表中已有相同地址"))
            }
            var replacedOldBaseUrl: String? = null
            val next = if (id == null) {
                current + ServerEndpoint(
                    id = UUID.randomUUID().toString(),
                    label = cleanLabel,
                    baseUrl = normalized,
                    kind = kind,
                    enabled = enabled,
                )
            } else {
                var matched = false
                val updated = current.map { item ->
                    if (item.id == id) {
                        matched = true
                        replacedOldBaseUrl = item.baseUrl
                        item.copy(
                            label = cleanLabel,
                            baseUrl = normalized,
                            kind = kind,
                            enabled = enabled,
                        )
                    } else {
                        item
                    }
                }
                if (matched) updated else current + ServerEndpoint(
                    id = id,
                    label = cleanLabel,
                    baseUrl = normalized,
                    kind = kind,
                    enabled = enabled,
                )
            }
            if (next.none { it.enabled }) {
                return Result.failure(IllegalArgumentException("至少保留一个启用的服务端地址"))
            }
            recentFailures.remove(normalized)
            if (replacedOldBaseUrl != null) recentFailures.remove(replacedOldBaseUrl)

            val storedActive = readActiveBaseUrlLocked()
            val nextActive = when {
                replacedOldBaseUrl != null && replacedOldBaseUrl == storedActive && enabled -> normalized
                next.count { it.enabled } == 1 -> next.first { it.enabled }.baseUrl
                next.any { it.enabled && it.baseUrl == storedActive } -> storedActive
                else -> next.first { it.enabled }.baseUrl
            }
            writeStateLocked(next, nextActive, readActiveOnLocalLocked())
            return Result.success(next)
        }
    }

    fun moveEndpoint(context: Context, id: String, delta: Int): List<ServerEndpoint> {
        init(context)
        synchronized(lock) {
            val current = readEndpointsLocked().toMutableList()
            val index = current.indexOfFirst { it.id == id }
            if (index < 0) return current
            val target = (index + delta).coerceIn(0, current.lastIndex)
            if (target == index) return current
            val item = current.removeAt(index)
            current.add(target, item)
            recentFailures.clear()
            val nextActive = if (current.any { it.enabled && it.baseUrl == readActiveBaseUrlLocked() }) {
                readActiveBaseUrlLocked()
            } else {
                current.firstOrNull { it.enabled }?.baseUrl.orEmpty()
            }
            writeStateLocked(current, nextActive, readActiveOnLocalLocked())
            return current
        }
    }

    fun setEndpointEnabled(
        context: Context,
        id: String,
        enabled: Boolean,
    ): Result<List<ServerEndpoint>> {
        init(context)
        synchronized(lock) {
            val current = readEndpointsLocked()
            val next = current.map { item ->
                if (item.id == id) item.copy(enabled = enabled) else item
            }
            if (next.none { it.enabled }) {
                return Result.failure(IllegalArgumentException("至少保留一个启用的服务端地址"))
            }
            val changed = next.firstOrNull { it.id == id }
            if (changed != null && enabled) {
                recentFailures.remove(changed.baseUrl)
            }
            val storedActive = readActiveBaseUrlLocked()
            val nextActive = if (next.any { it.enabled && it.baseUrl == storedActive }) {
                storedActive
            } else {
                next.first { it.enabled }.baseUrl
            }
            writeStateLocked(next, nextActive, readActiveOnLocalLocked())
            return Result.success(next)
        }
    }

    fun removeEndpoint(context: Context, id: String): Result<List<ServerEndpoint>> {
        init(context)
        synchronized(lock) {
            val current = readEndpointsLocked()
            val next = current.filterNot { it.id == id }
            if (next.none { it.enabled }) {
                return Result.failure(IllegalArgumentException("至少保留一个启用的服务端地址"))
            }
            current.firstOrNull { it.id == id }?.let { recentFailures.remove(it.baseUrl) }
            val storedActive = readActiveBaseUrlLocked()
            val nextActive = if (next.any { it.enabled && it.baseUrl == storedActive }) {
                storedActive
            } else {
                next.first { it.enabled }.baseUrl
            }
            writeStateLocked(next, nextActive, readActiveOnLocalLocked())
            return Result.success(next)
        }
    }

    fun selectActive(context: Context, id: String): List<ServerEndpoint> {
        init(context)
        synchronized(lock) {
            val current = readEndpointsLocked()
            val target = current.firstOrNull { it.id == id } ?: return current
            val next = if (target.enabled) {
                current
            } else {
                current.map { if (it.id == id) it.copy(enabled = true) else it }
            }
            recentFailures.clear()
            writeStateLocked(next, target.baseUrl, hasLocalOrVpnTransport(context))
            return next
        }
    }

    private fun isLoopbackEndpoint(baseUrl: String): Boolean = isLoopbackServerUrl(baseUrl)

    fun upsertLocalRootEndpoint(
        context: Context,
        port: Int = LOCAL_ROOT_DEFAULT_PORT,
        activate: Boolean = true,
    ): Result<List<ServerEndpoint>> {
        init(context)
        val safePort = if (port in 1..65535) port else LOCAL_ROOT_DEFAULT_PORT
        val targetUrl = localRootBaseUrl(safePort)
        synchronized(lock) {
            val current = readEndpointsLocked()
            val existing = current.firstOrNull {
                it.daemonId == LOCAL_ROOT_DAEMON_ID || it.baseUrl.equals(targetUrl, ignoreCase = true)
            }
            val updatedItem = ServerEndpoint(
                id = existing?.id ?: "local-root",
                label = "本机内核 (127.0.0.1:$safePort)",
                baseUrl = targetUrl,
                kind = ServerNetworkKind.Lan,
                enabled = true,
                daemonId = LOCAL_ROOT_DAEMON_ID,
                daemonName = LOCAL_ROOT_DAEMON_NAME,
                deviceToken = "",
            )
            val filtered = current.filterNot {
                it.daemonId == LOCAL_ROOT_DAEMON_ID || it.baseUrl.equals(targetUrl, ignoreCase = true)
            }
            val next = if (existing != null) {
                val idx = current.indexOfFirst {
                    it.daemonId == LOCAL_ROOT_DAEMON_ID || it.baseUrl.equals(targetUrl, ignoreCase = true)
                }.coerceIn(0, filtered.size)
                filtered.toMutableList().apply { add(idx, updatedItem) }
            } else {
                listOf(updatedItem) + filtered
            }
            if (existing != null && existing.baseUrl != targetUrl) {
                recentFailures.remove(existing.baseUrl)
            }
            recentFailures.remove(targetUrl)

            val storedActive = readActiveBaseUrlLocked()
            val nextActive = when {
                activate -> targetUrl
                next.any { it.enabled && it.baseUrl == storedActive } -> storedActive
                else -> targetUrl
            }
            writeStateLocked(next, nextActive, hasLocalOrVpnTransport(context))
            return Result.success(next)
        }
    }

    fun upsertMeshTunnelEndpoint(
        context: Context,
        nodeId: String,
        nodeName: String,
        localUrl: String,
        activate: Boolean = true,
    ): Result<List<ServerEndpoint>> {
        init(context)
        val normalized = normalizeServerBaseUrl(localUrl)
            ?: return Result.failure(IllegalArgumentException("无效的 Mesh 回环隧道地址"))
        val cleanNodeId = nodeId.trim().ifEmpty {
            return Result.failure(IllegalArgumentException("缺少节点 ID"))
        }
        val cleanName = sanitizeHostDisplayName(nodeName).ifEmpty { cleanNodeId.take(12) }
        val meshDaemonId = "mesh:$cleanNodeId"

        synchronized(lock) {
            val current = readEndpointsLocked()
            val existing = current.firstOrNull {
                it.daemonId == meshDaemonId || it.baseUrl.equals(normalized, ignoreCase = true)
            }
            val updatedItem = ServerEndpoint(
                id = existing?.id ?: "mesh-${cleanNodeId.take(12)}",
                label = "$cleanName (Mesh)",
                baseUrl = normalized,
                kind = ServerNetworkKind.Lan,
                enabled = true,
                daemonId = meshDaemonId,
                daemonName = cleanName,
                deviceToken = "",
            )
            val filtered = current.filterNot {
                it.daemonId == meshDaemonId || it.baseUrl.equals(normalized, ignoreCase = true)
            }
            val next = if (existing != null) {
                val idx = current.indexOfFirst {
                    it.daemonId == meshDaemonId || it.baseUrl.equals(normalized, ignoreCase = true)
                }.coerceIn(0, filtered.size)
                filtered.toMutableList().apply { add(idx, updatedItem) }
            } else {
                listOf(updatedItem) + filtered
            }
            if (existing != null && existing.baseUrl != normalized) {
                recentFailures.remove(existing.baseUrl)
            }
            recentFailures.remove(normalized)

            val storedActive = readActiveBaseUrlLocked()
            val nextActive = when {
                activate -> normalized
                next.any { it.enabled && it.baseUrl == storedActive } -> storedActive
                else -> normalized
            }
            writeStateLocked(next, nextActive, hasLocalOrVpnTransport(context))
            return Result.success(next)
        }
    }

    fun importPairedEndpoints(
        context: Context,
        daemonId: String,
        daemonName: String,
        deviceToken: String,
        endpoints: List<PairedEndpointInput>,
        preferredBaseUrl: String? = null,
    ): Result<List<ServerEndpoint>> {
        init(context)
        val normalizedAll = endpoints.mapNotNull { item ->
            val norm = normalizeServerBaseUrl(item.url) ?: return@mapNotNull null
            Triple(norm, item.kind.lowercase(Locale.US), item.label.trim())
        }.distinctBy { it.first.lowercase(Locale.US) }
        val nonLoopback = normalizedAll.filterNot { isLoopbackEndpoint(it.first) }
        val chosen = if (nonLoopback.isNotEmpty()) nonLoopback else normalizedAll
        if (chosen.isEmpty()) {
            return Result.failure(IllegalArgumentException("配对结果中没有可用的服务端地址"))
        }

        val cleanDaemonId = daemonId.trim()
        val cleanName = daemonName.trim()
        val cleanToken = deviceToken.trim()

        synchronized(lock) {
            val next = readEndpointsLocked().toMutableList()
            val importedUrls = mutableListOf<String>()
            for ((normUrl, rawKind, rawLabel) in chosen) {
                val mappedKind = when (rawKind) {
                    "public" -> ServerNetworkKind.Public
                    "lan", "mesh" -> ServerNetworkKind.Lan
                    else -> inferServerNetworkKind(normUrl)
                }
                val suffix = rawLabel.ifBlank {
                    when (rawKind) {
                        "mesh" -> "Astmora Mesh"
                        else -> mappedKind.label
                    }
                }
                val displayLabel = if (cleanName.isNotEmpty()) "$cleanName ($suffix)" else suffix
                val existingIdx = next.indexOfFirst { it.baseUrl.equals(normUrl, ignoreCase = true) }
                if (existingIdx >= 0) {
                    next[existingIdx] = next[existingIdx].copy(
                        label = displayLabel,
                        kind = mappedKind,
                        enabled = true,
                        daemonId = cleanDaemonId,
                        daemonName = cleanName,
                        deviceToken = cleanToken,
                    )
                } else {
                    next.add(
                        ServerEndpoint(
                            id = UUID.randomUUID().toString(),
                            label = displayLabel,
                            baseUrl = normUrl,
                            kind = mappedKind,
                            enabled = true,
                            daemonId = cleanDaemonId,
                            daemonName = cleanName,
                            deviceToken = cleanToken,
                        ),
                    )
                }
                recentFailures.remove(normUrl)
                importedUrls.add(normUrl)
            }
            val preferredNorm = preferredBaseUrl?.let { normalizeServerBaseUrl(it) }
            val activeUrl = if (preferredNorm != null && importedUrls.any { it.equals(preferredNorm, ignoreCase = true) }) {
                importedUrls.first { it.equals(preferredNorm, ignoreCase = true) }
            } else {
                importedUrls.first()
            }
            writeStateLocked(next, activeUrl, hasLocalOrVpnTransport(context))
            return Result.success(next)
        }
    }

    /** Device token already issued by [daemonId] (from a previous pairing), or empty. */
    fun deviceTokenForDaemon(context: Context?, daemonId: String): String {
        if (context != null) init(context)
        val clean = daemonId.trim()
        if (clean.isEmpty()) return ""
        synchronized(lock) {
            return readEndpointsLocked().firstOrNull {
                it.daemonId == clean && it.deviceToken.isNotBlank()
            }?.deviceToken.orEmpty()
        }
    }

    /**
     * Save a host found by LAN auto-discovery. Existing routes / tokens of the same daemon are
     * preserved and the discovered URL is merged in as a LAN route (IP changes are healed in place).
     */
    fun upsertDiscoveredHost(
        context: Context,
        daemonId: String,
        name: String,
        baseUrl: String,
        activate: Boolean = true,
    ): Result<List<ServerEndpoint>> {
        init(context)
        val normalized = normalizeServerBaseUrl(baseUrl)
            ?: return Result.failure(IllegalArgumentException("主机地址无效"))
        val cleanId = daemonId.trim()
        if (cleanId.isEmpty()) return Result.failure(IllegalArgumentException("缺少主机 ID"))
        val cleanName = name.trim().ifEmpty { cleanId.take(12) }
        synchronized(lock) {
            // Nothing persisted yet → the list only holds the implicit build-time default; replace it.
            val hasStored = parseEndpointsJson(preferences?.getString(KEY_ENDPOINTS, null)).isNotEmpty()
            val current = if (hasStored) readEndpointsLocked() else emptyList()
            val token = current.firstOrNull { it.daemonId == cleanId && it.deviceToken.isNotBlank() }
                ?.deviceToken.orEmpty()
            val kind = inferServerNetworkKind(normalized)
            val label = "$cleanName (${kind.label})"
            val existingIdx = current.indexOfFirst { it.baseUrl.equals(normalized, ignoreCase = true) }
            val next = current.toMutableList()
            if (existingIdx >= 0) {
                next[existingIdx] = next[existingIdx].copy(
                    label = label,
                    kind = kind,
                    enabled = true,
                    daemonId = cleanId,
                    daemonName = cleanName,
                    deviceToken = token.ifBlank { next[existingIdx].deviceToken },
                )
            } else {
                // Keep the daemon's routes grouped together: LAN route first within its space.
                val firstOfSpace = next.indexOfFirst { it.daemonId == cleanId }
                val item = ServerEndpoint(
                    id = UUID.randomUUID().toString(),
                    label = label,
                    baseUrl = normalized,
                    kind = kind,
                    enabled = true,
                    daemonId = cleanId,
                    daemonName = cleanName,
                    deviceToken = token,
                )
                if (firstOfSpace >= 0) next.add(firstOfSpace, item) else next.add(item)
            }
            recentFailures.remove(normalized)
            val storedActive = readActiveBaseUrlLocked()
            val nextActive = when {
                activate -> normalized
                next.any { it.enabled && it.baseUrl == storedActive } -> storedActive
                else -> normalized
            }
            writeStateLocked(next, nextActive, if (activate) hasLocalOrVpnTransport(context) else readActiveOnLocalLocked())
            return Result.success(next)
        }
    }

    fun hostSpaces(context: Context? = null): List<ServerHostSpace> {
        if (context != null) init(context)
        synchronized(lock) {
            val list = readEndpointsLocked()
            val active = readActiveBaseUrlLocked().ifEmpty {
                candidateEndpointsLocked(list, context).firstOrNull()?.baseUrl.orEmpty()
            }
            return groupEndpointsByHostSpace(list, active)
        }
    }

    fun activeHostSpace(context: Context? = null): ServerHostSpace? {
        val spaces = hostSpaces(context)
        return spaces.firstOrNull { it.active } ?: spaces.firstOrNull()
    }

    fun selectHostSpace(context: Context, spaceKey: String): List<ServerEndpoint> {
        init(context)
        synchronized(lock) {
            val current = readEndpointsLocked()
            val spaceItems = current.filter { it.spaceKey() == spaceKey }
            if (spaceItems.isEmpty()) return current
            val anyEnabled = spaceItems.any { it.enabled }
            val next = if (anyEnabled) {
                current
            } else {
                current.map { if (it.spaceKey() == spaceKey) it.copy(enabled = true) else it }
            }
            val targetSpaceItems = next.filter { it.spaceKey() == spaceKey && it.enabled }
            val hasLocal = hasLocalOrVpnTransport(context)
            val best = resolveCandidateEndpoints(
                endpoints = targetSpaceItems,
                activeBaseUrl = "",
                activeOnLocalTransport = null,
                hasLocalTransport = hasLocal,
                recentFailures = recentFailures,
                nowMs = System.currentTimeMillis(),
            ).firstOrNull() ?: targetSpaceItems.first()
            for (item in targetSpaceItems) {
                recentFailures.remove(item.baseUrl)
            }
            writeStateLocked(next, best.baseUrl, hasLocal)
            return next
        }
    }

    fun removeHostSpace(context: Context, spaceKey: String): Result<List<ServerEndpoint>> {
        init(context)
        synchronized(lock) {
            val current = readEndpointsLocked()
            val next = current.filterNot { it.spaceKey() == spaceKey }
            if (next.none { it.enabled }) {
                return Result.failure(IllegalArgumentException("至少保留一个启用的主机空间"))
            }
            current.filter { it.spaceKey() == spaceKey }.forEach { recentFailures.remove(it.baseUrl) }
            val storedActive = readActiveBaseUrlLocked()
            val nextActive = if (next.any { it.enabled && it.baseUrl == storedActive }) {
                storedActive
            } else {
                next.first { it.enabled }.baseUrl
            }
            writeStateLocked(next, nextActive, readActiveOnLocalLocked())
            return Result.success(next)
        }
    }

    fun resetToDefault(context: Context): List<ServerEndpoint> {
        init(context)
        val fallback = defaultEndpoint()
        synchronized(lock) {
            recentFailures.clear()
            val next = listOf(fallback)
            writeStateLocked(next, fallback.baseUrl, hasLocalOrVpnTransport(context))
            return next
        }
    }

    fun markSuccess(baseUrl: String, context: Context? = null) {
        if (context != null) init(context)
        val normalized = normalizeServerBaseUrl(baseUrl) ?: return
        synchronized(lock) {
            recentFailures.remove(normalized)
            val list = readEndpointsLocked()
            if (list.any { it.enabled && it.baseUrl == normalized }) {
                val local = hasLocalOrVpnTransport(context)
                writeActiveLocked(normalized, local)
            }
        }
    }

    fun markFailed(baseUrl: String) {
        val normalized = normalizeServerBaseUrl(baseUrl) ?: return
        synchronized(lock) {
            recentFailures[normalized] = System.currentTimeMillis()
        }
    }

    @JvmStatic
    fun markWebSocketSuccess(context: Context?, wsUrl: String) {
        val httpBase = httpBaseFromWebSocketUrl(wsUrl) ?: return
        markSuccess(httpBase, context)
    }

    @JvmStatic
    fun markWebSocketFailed(context: Context?, wsUrl: String) {
        if (context != null) init(context)
        val httpBase = httpBaseFromWebSocketUrl(wsUrl) ?: return
        markFailed(httpBase)
    }

    private fun readEndpointsLocked(): List<ServerEndpoint> {
        val raw = preferences?.getString(KEY_ENDPOINTS, null)
        val parsed = parseEndpointsJson(raw)
        if (parsed.isNotEmpty()) {
            return if (parsed.any { it.enabled }) {
                parsed
            } else {
                listOf(parsed.first().copy(enabled = true)) + parsed.drop(1)
            }
        }
        return listOf(defaultEndpoint())
    }

    private fun readActiveBaseUrlLocked(): String {
        val raw = preferences?.getString(KEY_ACTIVE_BASE_URL, null).orEmpty()
        return normalizeServerBaseUrl(raw).orEmpty()
    }

    private fun readActiveOnLocalLocked(): Boolean? {
        val prefs = preferences ?: return null
        if (!prefs.contains(KEY_ACTIVE_ON_LOCAL)) return null
        return prefs.getBoolean(KEY_ACTIVE_ON_LOCAL, true)
    }

    private fun candidateEndpointsLocked(
        list: List<ServerEndpoint>,
        context: Context?,
    ): List<ServerEndpoint> = resolveCandidateEndpoints(
        endpoints = list,
        activeBaseUrl = readActiveBaseUrlLocked(),
        activeOnLocalTransport = readActiveOnLocalLocked(),
        hasLocalTransport = hasLocalOrVpnTransport(context),
        recentFailures = recentFailures,
        nowMs = System.currentTimeMillis(),
    )

    private fun writeStateLocked(
        endpoints: List<ServerEndpoint>,
        activeBaseUrl: String,
        activeOnLocal: Boolean?,
    ) {
        val editor = preferences?.edit() ?: return
        editor.putString(KEY_ENDPOINTS, serializeEndpointsJson(endpoints))
        if (activeBaseUrl.isNotEmpty()) {
            editor.putString(KEY_ACTIVE_BASE_URL, activeBaseUrl)
        } else {
            editor.remove(KEY_ACTIVE_BASE_URL)
        }
        if (activeOnLocal != null) {
            editor.putBoolean(KEY_ACTIVE_ON_LOCAL, activeOnLocal)
        } else {
            editor.remove(KEY_ACTIVE_ON_LOCAL)
        }
        editor.apply()
    }

    private fun writeActiveLocked(activeBaseUrl: String, activeOnLocal: Boolean) {
        preferences?.edit()
            ?.putString(KEY_ACTIVE_BASE_URL, activeBaseUrl)
            ?.putBoolean(KEY_ACTIVE_ON_LOCAL, activeOnLocal)
            ?.apply()
    }
}
