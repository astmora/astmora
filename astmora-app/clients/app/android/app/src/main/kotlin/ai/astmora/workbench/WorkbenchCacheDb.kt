package ai.astmora.workbench

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import androidx.compose.runtime.mutableStateMapOf
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.util.Locale
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

private const val CACHE_DB_NAME = "astmora_workbench_cache.db"
private const val CACHE_DB_VERSION = 3
private const val TABLE_KV = "kv_store"
private const val KEY_AGENTS = "agents"
private const val KEY_PREVIEWS = "previews"
private const val PREFIX_JOURNAL = "journal:"
private const val PREFIX_DRAFT = "draft:"
private const val MAX_JOURNAL_ENTRIES = 60

internal data class TranscriptSearchHit(
    val agentId: String,
    val sessionId: String,
    val snippet: String,
    val at: String,
)

internal fun searchMessagesForKeyword(
    agentId: String,
    sessionId: String,
    messages: List<ChatMessage>,
    needle: String,
): TranscriptSearchHit? {
    val q = needle.trim()
    if (q.isBlank()) return null
    val lowerNeedle = q.lowercase(Locale.getDefault())
    for (msg in messages.asReversed()) {
        if (msg.kind != "user" && msg.kind != "assistant") continue
        if (msg.stop == "inbox") continue
        if (msg.kind == "user" && msg.stop.isNotBlank() && parseInternalWake(msg).wakeLabel != null) continue
        val clean = plainText(msg.text)
        if (clean.isBlank()) continue
        val idx = clean.lowercase(Locale.getDefault()).indexOf(lowerNeedle)
        if (idx >= 0) {
            val start = (idx - 16).coerceAtLeast(0)
            val end = (idx + q.length + 44).coerceAtMost(clean.length)
            val prefix = if (start > 0) "…" else ""
            val suffix = if (end < clean.length) "…" else ""
            return TranscriptSearchHit(
                agentId = agentId,
                sessionId = sessionId,
                snippet = prefix + clean.substring(start, end) + suffix,
                at = msg.at,
            )
        }
    }
    return null
}

private val cacheJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
    encodeDefaults = true
}

@Serializable
internal data class CachedAgentRecord(
    val id: String,
    val name: String = "",
    val nickname: String = "",
    val role: String = "",
    val status: String = "",
    val model: String = "",
    val reasoningEffort: String = "",
    val coordinatorEnabled: Boolean = false,
    val updatedAt: String = "",
    val windows: List<String> = emptyList(),
    val deviceId: String = "",
    val windowClients: Map<String, String> = emptyMap(),
    val windowAcpDevices: Map<String, String> = emptyMap(),
    val windowAcpAgents: Map<String, String> = emptyMap(),
    val windowAcpModes: Map<String, String> = emptyMap(),
    val windowAcpModels: Map<String, String> = emptyMap(),
    val windowTitles: Map<String, String> = emptyMap(),
    val windowStatuses: Map<String, String> = emptyMap(),
    val windowMeta: Map<String, SessionWindowMeta> = emptyMap(),
)

@Serializable
internal data class CachedPreviewRecord(
    val agentId: String,
    val text: String,
    val at: String,
)

@Serializable
internal data class CachedMessageRecord(
    val id: String,
    val mine: Boolean,
    val text: String,
    val at: String,
    val kind: String,
    val detail: String = "",
    val stop: String = "",
    val ok: Boolean? = null,
    val deviceName: String = "",
    val deviceKind: String = "",
)

@Serializable
internal data class CachedJournalRecord(
    val messages: List<CachedMessageRecord>,
    val hasMore: Boolean,
)

internal fun encodeAgentsCacheJson(agents: List<AgentSummary>): String {
    val payload = agents.map {
        CachedAgentRecord(
            id = it.id,
            name = it.name,
            nickname = it.nickname,
            role = it.role,
            status = it.status,
            model = it.model,
            reasoningEffort = it.reasoningEffort,
            coordinatorEnabled = it.coordinatorEnabled,
            updatedAt = it.updatedAt,
            windows = it.windows,
            deviceId = it.deviceId,
            windowClients = it.windowClients,
            windowAcpDevices = it.windowAcpDevices,
            windowAcpAgents = it.windowAcpAgents,
            windowAcpModes = it.windowAcpModes,
            windowAcpModels = it.windowAcpModels,
            windowTitles = it.windowTitles,
            windowStatuses = it.windowStatuses,
            windowMeta = it.windowMeta,
        )
    }
    return cacheJson.encodeToString(payload)
}

internal fun normalizeCachedSessionId(agentId: String, sessionId: String): String {
    val trimmed = sessionId.trim()
    return if (trimmed.isEmpty() || trimmed == "user:$agentId") "main" else trimmed
}

internal fun decodeAgentsCacheJson(raw: String): List<AgentSummary> {
    if (raw.isBlank()) return emptyList()
    return runCatching {
        cacheJson.decodeFromString<List<CachedAgentRecord>>(raw).map {
            val normalizedWindows = it.windows
                .map { sid -> normalizeCachedSessionId(it.id, sid) }
                .distinct()
                .ifEmpty { listOf("main") }
            val normalizedClients = it.windowClients.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedAcpDevices = it.windowAcpDevices.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedAcpAgents = it.windowAcpAgents.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedAcpModes = it.windowAcpModes.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedAcpModels = it.windowAcpModels.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedTitles = it.windowTitles.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedStatuses = it.windowStatuses.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            val normalizedMeta = it.windowMeta.entries.associate { (k, v) ->
                normalizeCachedSessionId(it.id, k) to v
            }
            AgentSummary(
                id = it.id,
                name = it.name,
                nickname = it.nickname,
                role = it.role,
                status = it.status,
                model = it.model,
                reasoningEffort = it.reasoningEffort,
                coordinatorEnabled = it.coordinatorEnabled,
                updatedAt = it.updatedAt,
                windows = normalizedWindows,
                deviceId = it.deviceId,
                windowClients = normalizedClients,
                windowAcpDevices = normalizedAcpDevices,
                windowAcpAgents = normalizedAcpAgents,
                windowAcpModes = normalizedAcpModes,
                windowAcpModels = normalizedAcpModels,
                windowTitles = normalizedTitles,
                windowStatuses = normalizedStatuses,
                windowMeta = normalizedMeta,
            )
        }
    }.getOrDefault(emptyList())
}

internal fun encodePreviewsCacheJson(previews: Map<String, RosterPreview>): String {
    val payload = previews.entries.map { (agentId, item) ->
        CachedPreviewRecord(agentId = agentId, text = item.text, at = item.at)
    }
    return cacheJson.encodeToString(payload)
}

internal fun decodePreviewsCacheJson(raw: String): Map<String, RosterPreview> {
    if (raw.isBlank()) return emptyMap()
    return runCatching {
        cacheJson.decodeFromString<List<CachedPreviewRecord>>(raw).associate {
            it.agentId to RosterPreview(text = it.text, at = it.at)
        }
    }.getOrDefault(emptyMap())
}

internal fun encodeJournalCacheJson(page: JournalPage): String {
    val payload = CachedJournalRecord(
        messages = page.messages.map {
            CachedMessageRecord(
                id = it.id,
                mine = it.mine,
                text = it.text,
                at = it.at,
                kind = it.kind,
                detail = it.detail,
                stop = it.stop,
                ok = it.ok,
                deviceName = it.deviceName,
                deviceKind = it.deviceKind,
            )
        },
        hasMore = page.hasMore,
    )
    return cacheJson.encodeToString(payload)
}

internal fun decodeJournalCacheJson(raw: String): JournalPage? {
    if (raw.isBlank()) return null
    return runCatching {
        val decoded = cacheJson.decodeFromString<CachedJournalRecord>(raw)
        JournalPage(
            messages = decoded.messages.map {
                ChatMessage(
                    id = it.id,
                    mine = it.mine,
                    text = it.text,
                    at = it.at,
                    kind = if (it.kind == "tool_result") "tool" else it.kind,
                    detail = it.detail,
                    stop = it.stop,
                    ok = it.ok,
                    deviceName = it.deviceName,
                    deviceKind = it.deviceKind,
                )
            },
            hasMore = decoded.hasMore,
        )
    }.getOrNull()
}

internal object WorkbenchCacheDb {
    private class CacheHelper(context: Context) : SQLiteOpenHelper(
        context.applicationContext,
        CACHE_DB_NAME,
        null,
        CACHE_DB_VERSION,
    ) {
        override fun onCreate(db: SQLiteDatabase) {
            db.execSQL(
                "CREATE TABLE IF NOT EXISTS $TABLE_KV (" +
                    "k TEXT PRIMARY KEY, " +
                    "v TEXT NOT NULL, " +
                    "updated_at INTEGER NOT NULL)",
            )
        }

        override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) {
            db.execSQL("DROP TABLE IF EXISTS $TABLE_KV")
            onCreate(db)
        }
    }

    private val lock = Any()
    private val writer: ExecutorService = Executors.newSingleThreadExecutor()
    @Volatile
    private var helper: CacheHelper? = null

    fun init(context: Context) {
        synchronized(lock) {
            if (helper == null) {
                helper = CacheHelper(context.applicationContext)
            }
        }
    }

    fun readAgents(): List<AgentSummary> {
        val raw = readValue(KEY_AGENTS) ?: return emptyList()
        return decodeAgentsCacheJson(raw)
    }

    fun writeAgentsAsync(agents: List<AgentSummary>) {
        if (helper == null) return
        val snapshot = agents.toList()
        writer.execute {
            writeValue(KEY_AGENTS, encodeAgentsCacheJson(snapshot))
        }
    }

    fun readPreviews(): Map<String, RosterPreview> {
        val raw = readValue(KEY_PREVIEWS) ?: return emptyMap()
        return decodePreviewsCacheJson(raw)
    }

    fun writePreviewsAsync(previews: Map<String, RosterPreview>) {
        if (helper == null) return
        val snapshot = previews.toMap()
        writer.execute {
            writeValue(KEY_PREVIEWS, encodePreviewsCacheJson(snapshot))
        }
    }

    fun readJournal(agentId: String, session: String): JournalPage? {
        val raw = readValue(journalKey(agentId, session)) ?: return null
        return decodeJournalCacheJson(raw)
    }

    fun writeJournalAsync(agentId: String, session: String, page: JournalPage) {
        if (helper == null) return
        val trimmed = JournalPage(
            messages = if (page.messages.size > 48) page.messages.takeLast(48) else page.messages,
            hasMore = page.hasMore,
        )
        writer.execute {
            writeValue(journalKey(agentId, session), encodeJournalCacheJson(trimmed), trimJournals = true)
        }
    }

    fun readAllDrafts(): Map<String, String> {
        val dbHelper = helper ?: return emptyMap()
        return synchronized(lock) {
            val out = mutableMapOf<String, String>()
            runCatching {
                dbHelper.readableDatabase.query(
                    TABLE_KV,
                    arrayOf("k", "v"),
                    "k LIKE ?",
                    arrayOf("$PREFIX_DRAFT%"),
                    null,
                    null,
                    null,
                ).use { cursor ->
                    while (cursor.moveToNext()) {
                        val key = cursor.getString(0).removePrefix(PREFIX_DRAFT)
                        val value = cursor.getString(1)
                        if (key.isNotBlank() && value.isNotBlank()) {
                            out[key] = value
                        }
                    }
                }
            }
            out
        }
    }

    fun writeDraftAsync(agentId: String, session: String, text: String) {
        if (helper == null) return
        val fullKey = "$PREFIX_DRAFT$agentId\u0000$session"
        if (text.isBlank()) {
            writer.execute { deleteValue(fullKey) }
        } else {
            writer.execute { writeValue(fullKey, text, trimJournals = false) }
        }
    }

    fun searchTranscripts(query: String, limit: Int = 20): List<TranscriptSearchHit> {
        val dbHelper = helper ?: return emptyList()
        val q = query.trim()
        if (q.length < 2) return emptyList()
        return synchronized(lock) {
            val hits = mutableListOf<TranscriptSearchHit>()
            runCatching {
                dbHelper.readableDatabase.query(
                    TABLE_KV,
                    arrayOf("k", "v"),
                    "k LIKE ?",
                    arrayOf("$PREFIX_JOURNAL%"),
                    null,
                    null,
                    "updated_at DESC",
                ).use { cursor ->
                    while (cursor.moveToNext()) {
                        val rawKey = cursor.getString(0).removePrefix(PREFIX_JOURNAL)
                        val sep = rawKey.indexOf('\u0000')
                        if (sep <= 0) continue
                        val agentId = rawKey.substring(0, sep)
                        val sessionId = rawKey.substring(sep + 1)
                        val page = decodeJournalCacheJson(cursor.getString(1)) ?: continue
                        searchMessagesForKeyword(agentId, sessionId, page.messages, q)?.let(hits::add)
                    }
                }
            }
            hits.sortedByDescending { it.at }.take(limit)
        }
    }

    fun clearAllAsync() {
        val dbHelper = helper ?: return
        writer.execute {
            synchronized(lock) {
                runCatching {
                    dbHelper.writableDatabase.delete(TABLE_KV, null, null)
                }
            }
        }
    }

    private fun deleteValue(key: String) {
        val dbHelper = helper ?: return
        synchronized(lock) {
            runCatching {
                dbHelper.writableDatabase.delete(TABLE_KV, "k = ?", arrayOf(key))
            }
        }
    }

    private fun journalKey(agentId: String, session: String): String =
        "$PREFIX_JOURNAL$agentId\u0000$session"

    private fun readValue(key: String): String? {
        val dbHelper = helper ?: return null
        return synchronized(lock) {
            runCatching {
                dbHelper.readableDatabase.query(
                    TABLE_KV,
                    arrayOf("v"),
                    "k = ?",
                    arrayOf(key),
                    null,
                    null,
                    null,
                ).use { cursor ->
                    if (cursor.moveToFirst()) cursor.getString(0) else null
                }
            }.getOrNull()
        }
    }

    private fun writeValue(key: String, value: String, trimJournals: Boolean = false) {
        val dbHelper = helper ?: return
        synchronized(lock) {
            runCatching {
                val db = dbHelper.writableDatabase
                val values = ContentValues().apply {
                    put("k", key)
                    put("v", value)
                    put("updated_at", System.currentTimeMillis())
                }
                db.insertWithOnConflict(TABLE_KV, null, values, SQLiteDatabase.CONFLICT_REPLACE)
                if (trimJournals) {
                    db.execSQL(
                        "DELETE FROM $TABLE_KV WHERE k LIKE ? AND k NOT IN (" +
                            "SELECT k FROM $TABLE_KV WHERE k LIKE ? ORDER BY updated_at DESC LIMIT $MAX_JOURNAL_ENTRIES" +
                            ")",
                        arrayOf("$PREFIX_JOURNAL%", "$PREFIX_JOURNAL%"),
                    )
                }
            }
        }
    }
}

internal object WorkbenchDraftStore {
    private val drafts = mutableStateMapOf<String, String>()
    @Volatile
    private var loaded = false

    private fun ensureLoaded() {
        if (loaded) return
        synchronized(this) {
            if (!loaded) {
                drafts.putAll(WorkbenchCacheDb.readAllDrafts())
                loaded = true
            }
        }
    }

    private fun key(agentId: String, session: String) = "$agentId\u0000$session"

    fun get(agentId: String, session: String): String {
        ensureLoaded()
        return drafts[key(agentId, session)].orEmpty()
    }

    fun set(agentId: String, session: String, text: String) {
        ensureLoaded()
        val k = key(agentId, session)
        if (text.isBlank()) {
            drafts.remove(k)
        } else {
            drafts[k] = text
        }
        WorkbenchCacheDb.writeDraftAsync(agentId, session, text)
    }

    fun previewDraftForAgent(agent: AgentSummary, mainSessionId: String): Pair<String, String>? {
        ensureLoaded()
        val mainDraft = drafts[key(agent.id, mainSessionId)].orEmpty()
        if (mainDraft.isNotBlank()) return mainSessionId to mainDraft.trim()
        agent.windows.forEach { win ->
            val d = drafts[key(agent.id, win)].orEmpty()
            if (d.isNotBlank()) return win to d.trim()
        }
        return null
    }

    fun clear() {
        drafts.clear()
        loaded = true
    }
}
