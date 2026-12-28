package ai.astmora.workbench

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.concurrent.CopyOnWriteArrayList

@Immutable
internal data class GroupWsSignalData(
    val event: String,
    val groupId: String,
    val seq: Long? = null,
    val nodeId: String = "",
    val agentId: String = "",
    val agentName: String = "",
    val typing: Boolean? = null,
    val error: String = "",
    val searchCount: Int? = null,
    val toolCount: Int? = null,
    val activeTool: String = "",
    val toolPreview: String = "",
    val startedAt: String = "",
)

internal object GroupWsBus {
    private val listeners = CopyOnWriteArrayList<(GroupWsSignalData) -> Unit>()

    fun subscribe(listener: (event: String, groupId: String) -> Unit): () -> Unit {
        val wrapped: (GroupWsSignalData) -> Unit = { sig ->
            if (sig.event != "agent_typing") listener(sig.event, sig.groupId)
        }
        listeners.add(wrapped)
        return { listeners.remove(wrapped) }
    }

    fun subscribeSignals(listener: (GroupWsSignalData) -> Unit): () -> Unit {
        listeners.add(listener)
        return { listeners.remove(listener) }
    }

    fun emit(signal: GroupWsSignalData) {
        listeners.forEach { fn -> runCatching { fn(signal) } }
    }
}

@Immutable
internal data class GroupItemData(
    val id: String,
    val name: String,
    val description: String = "",
    val visibility: String = "invite_only",
    val requireApproval: Boolean = true,
    val isDefault: Boolean = false,
    val isAccountMeshAll: Boolean = false,
    val groupKind: String = "",
    val latestSeq: Long = 0L,
    val memberCount: Long = 0L,
    val updatedAt: String = "",
) {
    val isOpenPublic: Boolean
        get() = isDefault || (visibility == "public" && !requireApproval)
    val isLocalOnly: Boolean
        get() = groupKind == "local_chat" || id.startsWith("lgrp_") || id.startsWith("local_")
}

@Immutable
internal data class GroupListMetaData(
    val groups: List<GroupItemData> = emptyList(),
    val selfNodeId: String = "",
    val selfDeviceName: String = "",
    val readSeqs: Map<String, Long> = emptyMap(),
    val e2eeGroups: Set<String> = emptySet(),
    val pinnedGroups: Set<String> = emptySet(),
    val mutedGroups: Set<String> = emptySet(),
    val avatars: Map<String, List<Pair<String, String>>> = emptyMap(),
) {
    fun loudUnreadCount(): Int {
        var total = 0L
        for (g in groups) {
            if (mutedGroups.contains(g.id)) continue
            val readSeq = readSeqs[g.id] ?: 0L
            total += (g.latestSeq - readSeq).coerceAtLeast(0L)
        }
        return total.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
    }
}

@Immutable
internal data class GroupMentionRef(
    val nodeId: String,
    val agentId: String = "",
)

@Immutable
internal data class GroupFailedTurnItem(
    val groupId: String,
    val agentId: String,
    val agentName: String,
    val triggerSeq: Long,
    val error: String,
    val attempts: Long = 0L,
    val failedAt: String = "",
)

@Immutable
internal data class GroupPendingTurnItem(
    val groupId: String,
    val nodeId: String = "",
    val agentId: String,
    val agentName: String,
    val triggerSeq: Long,
    val attempts: Long = 0L,
    val createdAt: String = "",
    val lastError: String = "",
    val searchCount: Int = 0,
    val toolCount: Int = 0,
    val activeTool: String = "",
    val toolPreview: String = "",
    val startedAt: String = "",
)

@Immutable
private data class GroupActiveTypingItem(
    val key: String,
    val agentId: String,
    val agentName: String,
    val nodeId: String = "",
    val isRemote: Boolean = false,
    val hostName: String = "",
    val searchCount: Int = 0,
    val toolCount: Int = 0,
    val activeTool: String = "",
    val toolPreview: String = "",
    val startedAtMs: Long = 0L,
)

@Immutable
internal data class GroupFileItem(
    val id: String,
    val groupId: String,
    val uploaderNodeId: String = "",
    val uploaderName: String = "",
    val fileName: String = "",
    val mimeType: String = "application/octet-stream",
    val sizeBytes: Long = 0L,
    val storageBackend: String = "local",
    val createdAt: String = "",
    val isImage: Boolean = false,
    val encrypted: Boolean = false,
    val locked: Boolean = false,
)

@Immutable
internal data class GroupFilePreviewSheet(
    val name: String,
    val rows: List<List<String>>,
    val totalRows: Int,
    val truncated: Boolean = false,
)

@Immutable
internal data class GroupFilePreviewData(
    val kind: String,
    val text: String = "",
    val language: String = "",
    val truncated: Boolean = false,
    val error: String = "",
    val sheets: List<GroupFilePreviewSheet> = emptyList(),
    val docLines: List<String> = emptyList(),
    val archiveEntries: List<String> = emptyList(),
)

@Immutable
internal data class GroupFilesPageData(
    val groupId: String,
    val storageBackend: String = "local",
    val files: List<GroupFileItem> = emptyList(),
)

@Immutable
private data class PendingGroupAttachmentAndroid(
    val key: String,
    val name: String,
    val mimeType: String,
    val sizeBytes: Long,
    val localBytes: ByteArray? = null,
    val spaceFile: GroupFileItem? = null,
)

@Immutable
internal data class GroupMessageItem(
    val seq: Long,
    val kind: String,
    val senderNodeId: String,
    val senderName: String,
    val body: String,
    val e2eeStatus: String = "",
    val senderType: String = "user",
    val senderAgentId: String = "",
    val senderAgentName: String = "",
    val turnStatus: String = "",
    val replyToSeq: Long? = null,
    val mentions: List<GroupMentionRef> = emptyList(),
    val files: List<GroupFileItem> = emptyList(),
    val createdAt: String = "",
)

@Immutable
internal data class GroupAgentItem(
    val nodeId: String,
    val agentId: String,
    val agentName: String,
    val nickname: String = "",
    val role: String = "",
    val deviceName: String = "",
    val online: Boolean = false,
) {
    val displayName: String
        get() = nickname.ifBlank { agentName.ifBlank { agentId } }
}

@Immutable
internal data class GroupMentionTarget(
    val key: String,
    val label: String,
    val hostName: String = "",
    val role: String = "",
    val nodeId: String,
    val agentId: String? = null,
    val isAgent: Boolean = false,
    val online: Boolean = true,
)

@Immutable
private data class GroupReplyTarget(
    val seq: Long,
    val senderLabel: String,
    val excerpt: String,
    val isAgent: Boolean,
    val nodeId: String,
    val agentId: String = "",
)

@Immutable
internal data class GroupBackgroundTaskItem(
    val groupId: String,
    val agentId: String,
    val agentName: String,
    val sessionId: String,
    val goal: String,
    val triggerSeq: Long? = null,
    val startedAt: String = "",
)

@Immutable
internal data class GroupEventsPageData(
    val groupId: String,
    val selfNodeId: String,
    val selfDeviceName: String,
    val hasKey: Boolean,
    val latestSeq: Long,
    val readSeq: Long,
    val hasMore: Boolean = false,
    val events: List<GroupMessageItem>,
    val failedTurns: List<GroupFailedTurnItem> = emptyList(),
    val pendingTurns: List<GroupPendingTurnItem> = emptyList(),
    val backgroundTasks: List<GroupBackgroundTaskItem> = emptyList(),
)

@Immutable
internal data class GroupMemberItem(
    val nodeId: String,
    val accountId: String = "",
    val accountHandle: String = "",
    val deviceName: String,
    val role: String,
    val online: Boolean,
)

@Immutable
internal data class GroupJoinRequestItem(
    val id: String,
    val nodeId: String,
    val deviceName: String,
    val message: String,
    val status: String,
)

@Immutable
internal data class GroupInviteData(
    val groupId: String,
    val groupName: String,
    val hasKey: Boolean,
    val inviteUri: String,
)

internal object GroupChatApi {
    private val json = Json { ignoreUnknownKeys = true }

    private fun parseObj(raw: String): JsonObject =
        runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())

    private fun JsonObject.strVal(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.longVal(key: String): Long =
        (this[key] as? JsonPrimitive)?.longOrNull ?: 0L

    private fun JsonObject.boolVal(key: String): Boolean =
        (this[key] as? JsonPrimitive)?.booleanOrNull ?: false

    private fun extractError(raw: String, fallback: String): String {
        val obj = parseObj(raw)
        return obj.strVal("message").ifBlank { obj.strVal("error") }.ifBlank { fallback }
    }

    suspend fun listGroups(scope: String? = null): Result<GroupListMetaData> = withContext(Dispatchers.IO) {
        runCatching {
            val qs = if (scope == "public") "?scope=public" else ""
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups$qs", "GET")
            if (status == 404 || status == 502) {
                return@runCatching GroupListMetaData()
            }
            if (status !in 200..299) {
                error(extractError(raw, "读取群聊列表失败 (HTTP $status)"))
            }
            val obj = parseObj(raw)
            val groups = (obj["groups"] as? JsonArray)?.mapNotNull { el ->
                val g = el as? JsonObject ?: return@mapNotNull null
                val id = g.strVal("id")
                if (id.isBlank()) return@mapNotNull null
                GroupItemData(
                    id = id,
                    name = g.strVal("name").ifBlank { id },
                    description = g.strVal("description"),
                    visibility = g.strVal("visibility").ifBlank { "invite_only" },
                    requireApproval = (g["require_approval"] as? JsonPrimitive)?.booleanOrNull ?: true,
                    isDefault = g.boolVal("is_default"),
                    isAccountMeshAll = g.boolVal("is_account_mesh_all"),
                    groupKind = g.strVal("group_kind"),
                    latestSeq = g.longVal("latest_seq"),
                    memberCount = g.longVal("member_count"),
                    updatedAt = g.strVal("updated_at"),
                )
            }.orEmpty().filterNot { it.groupKind == "state_machine" }
            val readSeqs = (obj["read_seqs"] as? JsonObject)?.mapNotNull { (k, v) ->
                val n = (v as? JsonPrimitive)?.longOrNull ?: return@mapNotNull null
                k to n
            }?.toMap().orEmpty()
            val e2eeGroups = (obj["e2ee_groups"] as? JsonArray)?.mapNotNull {
                (it as? JsonPrimitive)?.contentOrNull
            }?.toSet().orEmpty()
            val pinnedGroups = (obj["pinned_groups"] as? JsonArray)?.mapNotNull {
                (it as? JsonPrimitive)?.contentOrNull
            }?.toSet().orEmpty()
            val mutedGroups = (obj["muted_groups"] as? JsonArray)?.mapNotNull {
                (it as? JsonPrimitive)?.contentOrNull
            }?.toSet().orEmpty()
            val avatars = (obj["avatars"] as? JsonObject)?.mapNotNull { (gid, el) ->
                val arr = el as? JsonArray ?: return@mapNotNull null
                val membersList = arr.mapNotNull { mEl ->
                    val m = mEl as? JsonObject ?: return@mapNotNull null
                    val mid = m.strVal("agent_id").ifBlank { m.strVal("id") }
                    val mname = m.strVal("name").ifBlank { mid }
                    if (mid.isBlank() && mname.isBlank()) null else (mid to mname)
                }
                gid to membersList
            }?.toMap().orEmpty()
            GroupListMetaData(
                groups = groups,
                selfNodeId = obj.strVal("self_node_id"),
                selfDeviceName = obj.strVal("self_device_name"),
                readSeqs = readSeqs,
                e2eeGroups = e2eeGroups,
                pinnedGroups = pinnedGroups,
                mutedGroups = mutedGroups,
                avatars = avatars,
            )
        }
    }

    suspend fun createGroup(name: String, description: String, isPublic: Boolean): Result<GroupItemData> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    put("name", name.trim())
                    put("description", description.trim())
                    put("visibility", if (isPublic) "public" else "invite_only")
                    put("require_approval", true)
                }
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups", "POST", payload)
                if (status !in 200..299) error(extractError(raw, "创建群聊失败 (HTTP $status)"))
                val g = parseObj(raw)
                GroupItemData(
                    id = g.strVal("id"),
                    name = g.strVal("name").ifBlank { name.trim() },
                    description = g.strVal("description"),
                    visibility = g.strVal("visibility"),
                    latestSeq = g.longVal("latest_seq"),
                    memberCount = g.longVal("member_count"),
                    updatedAt = g.strVal("updated_at"),
                )
            }
        }

    suspend fun joinByInvite(uri: String, message: String): Result<Pair<String, Boolean>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    put("uri", uri.trim())
                    put("message", message.trim())
                }
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/join-invite", "POST", payload)
                if (status !in 200..299) error(extractError(raw, "加入群聊失败 (HTTP $status)"))
                val obj = parseObj(raw)
                val gid = obj.strVal("group_id")
                val jrStatus = (obj["join_request"] as? JsonObject)?.strVal("status").orEmpty()
                val joinedNow = obj.boolVal("already_member") || jrStatus == "approved"
                gid to joinedNow
            }
        }

    suspend fun getEvents(
        groupId: String,
        afterSeq: Long = 0L,
        beforeSeq: Long? = null,
        limit: Int = 80,
    ): Result<GroupEventsPageData> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val qs = buildString {
                append("after_seq=${afterSeq.coerceAtLeast(0L)}&limit=${limit.coerceIn(1, 200)}")
                if (beforeSeq != null && beforeSeq > 0L) {
                    append("&before_seq=$beforeSeq")
                }
            }
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/events?$qs", "GET")
            if (status !in 200..299) error(extractError(raw, "拉取群消息失败 (HTTP $status)"))
            val obj = parseObj(raw)
            val events = (obj["events"] as? JsonArray)?.mapNotNull { el ->
                val e = el as? JsonObject ?: return@mapNotNull null
                val payloadObj = e["payload"] as? JsonObject
                val replySeq = (payloadObj?.get("reply_to_seq") as? JsonPrimitive)?.longOrNull?.takeIf { it > 0L }
                val mentions = (e["mentions"] as? JsonArray)?.mapNotNull { mel ->
                    val m = mel as? JsonObject ?: return@mapNotNull null
                    val nid = m.strVal("node_id")
                    if (nid.isBlank()) return@mapNotNull null
                    GroupMentionRef(
                        nodeId = nid,
                        agentId = m.strVal("agent_id"),
                    )
                }.orEmpty()
                val attachedFiles = (payloadObj?.get("files") as? JsonArray)?.mapNotNull { fel ->
                    val f = fel as? JsonObject ?: return@mapNotNull null
                    parseFileObj(groupId, f)
                }.orEmpty()
                GroupMessageItem(
                    seq = e.longVal("seq"),
                    kind = e.strVal("kind").ifBlank { "message" },
                    senderNodeId = e.strVal("sender_node_id"),
                    senderName = e.strVal("sender_name"),
                    body = (e["body"] as? JsonPrimitive)?.contentOrNull.orEmpty(),
                    e2eeStatus = payloadObj?.strVal("e2ee_status").orEmpty(),
                    senderType = payloadObj?.strVal("sender_type").orEmpty().ifBlank { "user" },
                    senderAgentId = payloadObj?.strVal("sender_agent_id").orEmpty(),
                    senderAgentName = payloadObj?.strVal("sender_agent_nickname")
                        ?.takeIf { it.isNotBlank() }
                        ?: payloadObj?.strVal("sender_agent_name").orEmpty(),
                    turnStatus = payloadObj?.strVal("turn_status").orEmpty(),
                    replyToSeq = replySeq,
                    mentions = mentions,
                    files = attachedFiles,
                    createdAt = e.strVal("created_at"),
                )
            }.orEmpty()
            val failedTurns = (obj["failed_turns"] as? JsonArray)?.mapNotNull { el ->
                val f = el as? JsonObject ?: return@mapNotNull null
                val aid = f.strVal("agent_id")
                val tseq = f.longVal("trigger_seq")
                if (aid.isBlank() || tseq <= 0L) return@mapNotNull null
                GroupFailedTurnItem(
                    groupId = f.strVal("group_id").ifBlank { groupId },
                    agentId = aid,
                    agentName = f.strVal("agent_name").ifBlank { aid },
                    triggerSeq = tseq,
                    error = f.strVal("error"),
                    attempts = f.longVal("attempts"),
                    failedAt = f.strVal("failed_at"),
                )
            }.orEmpty()
            val pendingTurns = (obj["pending_turns"] as? JsonArray)?.mapNotNull { el ->
                val p = el as? JsonObject ?: return@mapNotNull null
                val aid = p.strVal("agent_id")
                val tseq = p.longVal("trigger_seq")
                if (aid.isBlank()) return@mapNotNull null
                GroupPendingTurnItem(
                    groupId = p.strVal("group_id").ifBlank { groupId },
                    nodeId = p.strVal("node_id"),
                    agentId = aid,
                    agentName = p.strVal("agent_name").ifBlank { aid },
                    triggerSeq = tseq,
                    attempts = p.longVal("attempts"),
                    createdAt = p.strVal("created_at"),
                    lastError = p.strVal("last_error"),
                    searchCount = p.longVal("search_count").toInt().coerceAtLeast(0),
                    toolCount = p.longVal("tool_count").toInt().coerceAtLeast(0),
                    activeTool = p.strVal("active_tool"),
                    toolPreview = p.strVal("tool_preview"),
                    startedAt = p.strVal("started_at"),
                )
            }.orEmpty()
            val backgroundTasks = (obj["background_tasks"] as? JsonArray)?.mapNotNull { el ->
                val b = el as? JsonObject ?: return@mapNotNull null
                val aid = b.strVal("agent_id")
                val sid = b.strVal("session_id")
                if (aid.isBlank() || sid.isBlank()) return@mapNotNull null
                GroupBackgroundTaskItem(
                    groupId = b.strVal("group_id").ifBlank { groupId },
                    agentId = aid,
                    agentName = b.strVal("agent_name").ifBlank { aid },
                    sessionId = sid,
                    goal = b.strVal("goal"),
                    triggerSeq = (b["trigger_seq"] as? JsonPrimitive)?.longOrNull?.takeIf { it > 0L },
                    startedAt = b.strVal("started_at"),
                )
            }.orEmpty()
            GroupEventsPageData(
                groupId = obj.strVal("group_id").ifBlank { groupId },
                selfNodeId = obj.strVal("self_node_id"),
                selfDeviceName = obj.strVal("self_device_name"),
                hasKey = obj.boolVal("has_key"),
                latestSeq = obj.longVal("latest_seq"),
                readSeq = obj.longVal("read_seq"),
                hasMore = obj.boolVal("has_more"),
                events = events,
                failedTurns = failedTurns,
                pendingTurns = pendingTurns,
                backgroundTasks = backgroundTasks,
            )
        }
    }

    suspend fun retryEvent(
        groupId: String,
        seq: Long,
        agentId: String? = null,
    ): Result<List<String>> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val payload = buildJsonObject {
                if (!agentId.isNullOrBlank()) {
                    put("agent_id", agentId)
                }
            }
            val (status, raw) = WorkbenchApi.rawJsonRequest(
                "/api/groups/$enc/events/$seq/retry",
                "POST",
                payload,
            )
            if (status !in 200..299) error(extractError(raw, "重试失败 (HTTP $status)"))
            val obj = parseObj(raw)
            (obj["retried_agents"] as? JsonArray)?.mapNotNull {
                (it as? JsonPrimitive)?.contentOrNull
            }.orEmpty()
        }
    }

    suspend fun stopAgent(
        groupId: String,
        agentId: String,
        sessionId: String? = null,
    ): Result<Boolean> = withContext(Dispatchers.IO) {
        runCatching {
            val encGroup = Uri.encode(groupId)
            val encAgent = Uri.encode(agentId)
            val payload = buildJsonObject {
                if (!sessionId.isNullOrBlank()) {
                    put("session_id", sessionId)
                }
            }
            val (status, raw) = WorkbenchApi.rawJsonRequest(
                "/api/groups/$encGroup/agents/$encAgent/stop",
                "POST",
                payload,
            )
            if (status !in 200..299) error(extractError(raw, "停止失败 (HTTP $status)"))
            parseObj(raw).boolVal("stopped")
        }
    }

    private fun parseFileObj(groupId: String, f: JsonObject): GroupFileItem? {
        val fid = f.strVal("id")
        if (fid.isBlank()) return null
        val mime = f.strVal("mime_type").ifBlank { "application/octet-stream" }
        val name = f.strVal("file_name").ifBlank { fid }
        return GroupFileItem(
            id = fid,
            groupId = f.strVal("group_id").ifBlank { groupId },
            uploaderNodeId = f.strVal("uploader_node_id"),
            uploaderName = f.strVal("uploader_name"),
            fileName = name,
            mimeType = mime,
            sizeBytes = f.longVal("size_bytes"),
            storageBackend = f.strVal("storage_backend").ifBlank { "local" },
            createdAt = f.strVal("created_at"),
            isImage = f.boolVal("is_image") || mime.lowercase().startsWith("image/"),
            encrypted = f.boolVal("encrypted"),
            locked = f.boolVal("locked"),
        )
    }

    suspend fun listFiles(groupId: String, limit: Int = 200): Result<GroupFilesPageData> =
        withContext(Dispatchers.IO) {
            runCatching {
                val enc = Uri.encode(groupId)
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/files?limit=$limit", "GET")
                if (status == 404 || status == 502) return@runCatching GroupFilesPageData(groupId)
                if (status !in 200..299) error(extractError(raw, "读取群空间文件失败 (HTTP $status)"))
                val obj = parseObj(raw)
                val files = (obj["files"] as? JsonArray)?.mapNotNull { el ->
                    val f = el as? JsonObject ?: return@mapNotNull null
                    parseFileObj(groupId, f)
                }.orEmpty()
                GroupFilesPageData(
                    groupId = obj.strVal("group_id").ifBlank { groupId },
                    storageBackend = obj.strVal("storage_backend").ifBlank { "local" },
                    files = files,
                )
            }
        }

    suspend fun uploadFile(
        groupId: String,
        fileName: String,
        mimeType: String,
        bytes: ByteArray,
    ): Result<GroupFileItem> = withContext(Dispatchers.IO) {
        runCatching {
            val encGroup = Uri.encode(groupId)
            val encName = Uri.encode(fileName.ifBlank { "file.bin" })
            val cleanMime = mimeType.ifBlank { "application/octet-stream" }
            val encMime = Uri.encode(cleanMime)
            val (status, raw) = WorkbenchApi.rawBinaryUpload(
                "/api/groups/$encGroup/files?name=$encName&mime=$encMime",
                bytes = bytes,
                contentType = cleanMime,
            )
            if (status !in 200..299) error(extractError(raw, "上传群文件失败 (HTTP $status)"))
            val obj = parseObj(raw)
            parseFileObj(groupId, obj) ?: error("服务端返回的文件信息无效")
        }
    }

    suspend fun downloadFileBytes(groupId: String, fileId: String): Result<ByteArray> =
        withContext(Dispatchers.IO) {
            runCatching {
                val encGroup = Uri.encode(groupId)
                val encFile = Uri.encode(fileId)
                val (status, bytes) = WorkbenchApi.rawBytesGet("/api/groups/$encGroup/files/$encFile/content")
                if (status !in 200..299) error("下载群文件失败 (HTTP $status)")
                bytes
            }
        }

    suspend fun getFilePreview(groupId: String, fileId: String): Result<GroupFilePreviewData> =
        withContext(Dispatchers.IO) {
            runCatching {
                val encGroup = Uri.encode(groupId)
                val encFile = Uri.encode(fileId)
                val (status, raw) = WorkbenchApi.rawJsonRequest(
                    "/api/groups/$encGroup/files/$encFile/preview",
                    "GET",
                    readTimeoutMs = 30_000L,
                )
                if (status !in 200..299) error(extractError(raw, "加载文件预览失败 (HTTP $status)"))
                val obj = parseObj(raw)
                val kind = obj.strVal("kind").ifBlank { "binary" }
                val officeObj = obj["office"] as? JsonObject
                val officeKind = officeObj?.strVal("kind").orEmpty()
                val sheets = if (kind == "office" && officeKind == "xlsx") {
                    (officeObj?.get("sheets") as? JsonArray)?.mapNotNull { sel ->
                        val s = sel as? JsonObject ?: return@mapNotNull null
                        val rows = (s["rows"] as? JsonArray)?.mapNotNull { rel ->
                            val r = rel as? JsonArray ?: return@mapNotNull null
                            r.map { cell -> (cell as? JsonPrimitive)?.contentOrNull.orEmpty() }
                        }.orEmpty()
                        GroupFilePreviewSheet(
                            name = s.strVal("name").ifBlank { "Sheet" },
                            rows = rows,
                            totalRows = s.longVal("total_rows").toInt(),
                            truncated = s.boolVal("truncated"),
                        )
                    }.orEmpty()
                } else {
                    emptyList()
                }
                val docLines = buildList {
                    if (kind == "office" && officeKind == "docx") {
                        (officeObj?.get("blocks") as? JsonArray)?.forEach { bel ->
                            val b = bel as? JsonObject ?: return@forEach
                            when (b.strVal("type")) {
                                "heading" -> add("## ${b.strVal("text")}")
                                "paragraph" -> add(b.strVal("text"))
                                "table" -> {
                                    (b["rows"] as? JsonArray)?.forEach { rel ->
                                        val row = (rel as? JsonArray)?.map {
                                            (it as? JsonPrimitive)?.contentOrNull.orEmpty()
                                        }.orEmpty()
                                        if (row.isNotEmpty()) add(row.joinToString(" | "))
                                    }
                                }
                            }
                        }
                    } else if (kind == "office" && officeKind == "pptx") {
                        (officeObj?.get("slides") as? JsonArray)?.forEach { sel ->
                            val s = sel as? JsonObject ?: return@forEach
                            add("### Slide ${s.longVal("index")}: ${s.strVal("title")}")
                            (s["bullets"] as? JsonArray)?.forEach { bt ->
                                val line = (bt as? JsonPrimitive)?.contentOrNull.orEmpty()
                                if (line.isNotBlank()) add("- $line")
                            }
                        }
                    }
                }
                val archiveEntries = (obj["entries"] as? JsonArray)?.mapNotNull { eel ->
                    val e = eel as? JsonObject ?: return@mapNotNull null
                    val path = e.strVal("path")
                    if (path.isBlank()) return@mapNotNull null
                    val sz = e.longVal("size")
                    if (e.boolVal("is_dir")) "📁 $path" else "$path (${formatGroupFileSize(sz)})"
                }.orEmpty()
                GroupFilePreviewData(
                    kind = kind,
                    text = (obj["text"] as? JsonPrimitive)?.contentOrNull.orEmpty(),
                    language = obj.strVal("language"),
                    truncated = obj.boolVal("truncated"),
                    error = obj.strVal("error"),
                    sheets = sheets,
                    docLines = docLines,
                    archiveEntries = archiveEntries,
                )
            }
        }

    suspend fun deleteFile(groupId: String, fileId: String): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val encGroup = Uri.encode(groupId)
                val encFile = Uri.encode(fileId)
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$encGroup/files/$encFile", "DELETE")
                if (status !in 200..299) error(extractError(raw, "删除群文件失败 (HTTP $status)"))
            }
        }

    data class GroupSettingsData(
        val name: String,
        val description: String,
        val visibility: String,
        val requireApproval: Boolean,
        val myRole: String,
        val hasKey: Boolean,
        val spaceDir: String,
        val localCacheFiles: Int,
        val localCacheBytes: Long,
        val cloudFiles: Int,
        val cloudBytes: Long,
        val speakPolicy: String,
        val dailyWakeLimit: Int,
        val autoUploadExports: Boolean,
        val customSpaceDir: String,
        val pinned: Boolean,
        val muted: Boolean,
    )

    suspend fun getSettings(groupId: String): Result<GroupSettingsData> =
        withContext(Dispatchers.IO) {
            runCatching {
                val enc = Uri.encode(groupId)
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/settings", "GET")
                if (status !in 200..299) error(extractError(raw, "读取群设置失败 (HTTP $status)"))
                val obj = parseObj(raw)
                val g = obj["group"] as? JsonObject ?: JsonObject(emptyMap())
                val p = obj["policy"] as? JsonObject ?: JsonObject(emptyMap())
                GroupSettingsData(
                    name = g.strVal("name"),
                    description = g.strVal("description"),
                    visibility = g.strVal("visibility").ifBlank { "private" },
                    requireApproval = g.boolVal("require_approval"),
                    myRole = obj.strVal("my_role"),
                    hasKey = obj.boolVal("has_key"),
                    spaceDir = obj.strVal("space_dir"),
                    localCacheFiles = obj.longVal("local_cache_files").toInt(),
                    localCacheBytes = obj.longVal("local_cache_bytes"),
                    cloudFiles = obj.longVal("cloud_files").toInt(),
                    cloudBytes = obj.longVal("cloud_bytes"),
                    speakPolicy = p.strVal("speak_policy").ifBlank { "mention_only" },
                    dailyWakeLimit = p.longVal("daily_wake_limit").toInt().takeIf { it > 0 } ?: 20,
                    autoUploadExports = (p["auto_upload_exports"] as? JsonPrimitive)?.booleanOrNull ?: true,
                    customSpaceDir = p.strVal("custom_space_dir"),
                    pinned = p.boolVal("pinned"),
                    muted = p.boolVal("muted"),
                )
            }
        }

    suspend fun updateGroup(
        groupId: String,
        name: String,
        description: String,
        requireApproval: Boolean,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val body = buildJsonObject {
                put("name", name.trim())
                put("description", description.trim())
                put("require_approval", requireApproval)
            }
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc", "PATCH", body)
            if (status !in 200..299) error(extractError(raw, "更新群信息失败 (HTTP $status)"))
        }
    }

    suspend fun updatePolicy(
        groupId: String,
        speakPolicy: String,
        dailyWakeLimit: Int,
        autoUploadExports: Boolean,
        customSpaceDir: String,
        pinned: Boolean,
        muted: Boolean,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val body = buildJsonObject {
                put("speak_policy", speakPolicy)
                put("daily_wake_limit", dailyWakeLimit)
                put("auto_upload_exports", autoUploadExports)
                if (customSpaceDir.isNotBlank()) put("custom_space_dir", customSpaceDir.trim())
                put("pinned", pinned)
                put("muted", muted)
            }
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/policy", "PUT", body)
            if (status !in 200..299) error(extractError(raw, "保存本机偏好失败 (HTTP $status)"))
        }
    }

    suspend fun clearCache(groupId: String): Result<Pair<Int, Long>> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/cache/clear", "POST", buildJsonObject {})
            if (status !in 200..299) error(extractError(raw, "清理缓存失败 (HTTP $status)"))
            val obj = parseObj(raw)
            Pair(obj.longVal("cleared_files").toInt(), obj.longVal("cleared_bytes"))
        }
    }

    suspend fun leaveGroup(groupId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/leave", "POST", buildJsonObject {})
            if (status !in 200..299) error(extractError(raw, "退出群聊失败 (HTTP $status)"))
        }
    }

    suspend fun deleteGroup(groupId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc", "DELETE")
            if (status !in 200..299) error(extractError(raw, "解散群聊失败 (HTTP $status)"))
        }
    }

    suspend fun sendMessage(
        groupId: String,
        text: String,
        mentions: List<GroupMentionTarget>,
        replyToSeq: Long? = null,
        fileIds: List<String> = emptyList(),
    ): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val enc = Uri.encode(groupId)
                val payload = buildJsonObject {
                    put("kind", "message")
                    put("body", text)
                    put(
                        "payload",
                        buildJsonObject {
                            if (replyToSeq != null && replyToSeq > 0L) {
                                put("reply_to_seq", replyToSeq)
                            }
                            if (fileIds.isNotEmpty()) {
                                put(
                                    "file_ids",
                                    buildJsonArray {
                                        fileIds.distinct().forEach { add(JsonPrimitive(it)) }
                                    },
                                )
                            }
                        },
                    )
                    put(
                        "mentions",
                        buildJsonArray {
                            mentions.forEach { m ->
                                add(
                                    buildJsonObject {
                                        put("node_id", m.nodeId)
                                        if (!m.agentId.isNullOrBlank()) {
                                            put("agent_id", m.agentId)
                                        }
                                    },
                                )
                            }
                        },
                    )
                }
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/events", "POST", payload)
                if (status !in 200..299) error(extractError(raw, "发送失败 (HTTP $status)"))
            }
        }

    suspend fun markRead(groupId: String, seq: Long) = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            WorkbenchApi.rawJsonRequest(
                "/api/groups/$enc/read",
                "POST",
                buildJsonObject { put("seq", seq) },
            )
        }
    }

    suspend fun getInvite(groupId: String): Result<GroupInviteData> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/invite", "GET")
            if (status !in 200..299) error(extractError(raw, "生成邀请链接失败 (HTTP $status)"))
            val obj = parseObj(raw)
            GroupInviteData(
                groupId = obj.strVal("group_id").ifBlank { groupId },
                groupName = obj.strVal("group_name"),
                hasKey = obj.boolVal("has_key"),
                inviteUri = obj.strVal("invite_uri"),
            )
        }
    }

    suspend fun listMembers(groupId: String): Result<List<GroupMemberItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/members", "GET")
            if (status !in 200..299) error(extractError(raw, "读取成员失败 (HTTP $status)"))
            val obj = parseObj(raw)
            (obj["members"] as? JsonArray)?.mapNotNull { el ->
                val m = el as? JsonObject ?: return@mapNotNull null
                val nid = m.strVal("node_id")
                if (nid.isBlank()) return@mapNotNull null
                GroupMemberItem(
                    nodeId = nid,
                    accountId = m.strVal("account_id"),
                    accountHandle = m.strVal("account_handle"),
                    deviceName = m.strVal("device_name").ifBlank { nid.take(10) },
                    role = m.strVal("role").ifBlank { "member" },
                    online = m.boolVal("online"),
                )
            }.orEmpty()
        }
    }

    suspend fun listJoinRequests(groupId: String): Result<List<GroupJoinRequestItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/join-requests", "GET")
            if (status == 403 || status == 502) return@runCatching emptyList()
            if (status !in 200..299) error(extractError(raw, "读取申请失败 (HTTP $status)"))
            val obj = parseObj(raw)
            (obj["requests"] as? JsonArray)?.mapNotNull { el ->
                val r = el as? JsonObject ?: return@mapNotNull null
                val id = r.strVal("id")
                if (id.isBlank()) return@mapNotNull null
                GroupJoinRequestItem(
                    id = id,
                    nodeId = r.strVal("node_id"),
                    deviceName = r.strVal("device_name").ifBlank { r.strVal("node_id").take(10) },
                    message = r.strVal("message"),
                    status = r.strVal("status"),
                )
            }.orEmpty()
        }
    }

    suspend fun reviewJoinRequest(groupId: String, requestId: String, approve: Boolean): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val encG = Uri.encode(groupId)
                val encR = Uri.encode(requestId)
                val payload = buildJsonObject {
                    put("approve", approve)
                    put("role", "member")
                }
                val (status, raw) = WorkbenchApi.rawJsonRequest(
                    "/api/groups/$encG/join-requests/$encR/review",
                    "POST",
                    payload,
                )
                if (status !in 200..299) error(extractError(raw, "审批失败 (HTTP $status)"))
            }
        }

    suspend fun listAgents(groupId: String): Result<List<GroupAgentItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val enc = Uri.encode(groupId)
            val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/agents", "GET")
            if (status == 404 || status == 502) return@runCatching emptyList()
            if (status !in 200..299) error(extractError(raw, "读取群智能体失败 (HTTP $status)"))
            val obj = parseObj(raw)
            (obj["agents"] as? JsonArray)?.mapNotNull { el ->
                val a = el as? JsonObject ?: return@mapNotNull null
                val nid = a.strVal("node_id")
                val aid = a.strVal("agent_id")
                if (nid.isBlank() || aid.isBlank()) return@mapNotNull null
                GroupAgentItem(
                    nodeId = nid,
                    agentId = aid,
                    agentName = a.strVal("agent_name").ifBlank { aid },
                    nickname = a.strVal("nickname"),
                    role = a.strVal("role"),
                    deviceName = a.strVal("device_name").ifBlank { nid.take(10) },
                    online = a.boolVal("online"),
                )
            }.orEmpty()
        }
    }

    suspend fun addAgent(groupId: String, agentId: String, agentName: String, role: String = ""): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val enc = Uri.encode(groupId)
                val payload = buildJsonObject {
                    put("agent_id", agentId)
                    if (agentName.isNotBlank()) put("agent_name", agentName)
                    if (role.isNotBlank()) put("role", role)
                }
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$enc/agents", "POST", payload)
                if (status !in 200..299) error(extractError(raw, "添加群智能体失败 (HTTP $status)"))
            }
        }

    suspend fun removeAgent(groupId: String, nodeId: String, agentId: String): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val encG = Uri.encode(groupId)
                val encN = Uri.encode(nodeId)
                val encA = Uri.encode(agentId)
                val (status, raw) = WorkbenchApi.rawJsonRequest("/api/groups/$encG/agents/$encN/$encA", "DELETE")
                if (status !in 200..299) error(extractError(raw, "移出群智能体失败 (HTTP $status)"))
            }
        }
}

private fun copyGroupClipboard(context: Context, label: String, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
    cm?.setPrimaryClip(ClipData.newPlainText(label, text))
    Toast.makeText(context, "已复制$label", Toast.LENGTH_SHORT).show()
}

private fun shortGroupNode(id: String): String =
    if (id.length <= 12) id else "${id.take(6)}…${id.takeLast(4)}"

private val CLOCK_FMT: DateTimeFormatter = DateTimeFormatter.ofPattern("HH:mm")
private val MD_FMT: DateTimeFormatter = DateTimeFormatter.ofPattern("M月d日 HH:mm")

private fun parseIsoMillis(iso: String): Long =
    runCatching { Instant.parse(iso).toEpochMilli() }.getOrDefault(0L)

private fun formatGroupClock(iso: String): String {
    if (iso.isBlank()) return ""
    return runCatching {
        Instant.parse(iso).atZone(ZoneId.systemDefault()).format(CLOCK_FMT)
    }.getOrDefault("")
}

private fun formatGroupDividerTime(iso: String): String {
    if (iso.isBlank()) return ""
    return runCatching {
        val zdt = Instant.parse(iso).atZone(ZoneId.systemDefault())
        val today = LocalDate.now(ZoneId.systemDefault())
        val date = zdt.toLocalDate()
        when (date) {
            today -> "今天 ${zdt.format(CLOCK_FMT)}"
            today.minusDays(1) -> "昨天 ${zdt.format(CLOCK_FMT)}"
            else -> zdt.format(MD_FMT)
        }
    }.getOrDefault("")
}

private fun singleLineGroupExcerpt(text: String, maxLen: Int = 64): String {
    val clean = text
        .replace(Regex("```[\\s\\S]*?```"), "[代码块]")
        .replace(Regex("[#*_`>|]"), "")
        .replace(Regex("\\s+"), " ")
        .trim()
    return if (clean.length <= maxLen) clean else "${clean.take(maxLen)}…"
}

private fun senderTintColor(seed: String): Color {
    val palette = listOf(
        Color(0xFF0EA5E9),
        Color(0xFF10B981),
        Color(0xFF8B5CF6),
        Color(0xFFF59E0B),
        Color(0xFFF43F5E),
        Color(0xFF14B8A6),
    )
    var h = 0
    for (ch in seed) h = h * 31 + ch.code
    return palette[kotlin.math.abs(h) % palette.size]
}

private data class AndroidInlineMention(
    val start: Int,
    val query: String,
)

private fun detectAndroidInlineMention(text: String): AndroidInlineMention? {
    val atIdx = text.lastIndexOf('@')
    if (atIdx < 0) return null
    if (atIdx > 0) {
        val prev = text[atIdx - 1]
        if (!prev.isWhitespace() && prev !in ",，。！？；：()（）【】") return null
    }
    val query = text.substring(atIdx + 1)
    if (query.length > 24 || query.any { it.isWhitespace() }) return null
    return AndroidInlineMention(start = atIdx, query = query)
}

private fun GroupMessageItem.senderIdentityKey(): String =
    if (senderType == "agent") "agent:$senderNodeId:$senderAgentId" else "node:$senderNodeId"

private fun GroupMessageItem.senderDisplayName(): String =
    if (senderType == "agent") {
        senderAgentName.ifBlank { senderAgentId.ifBlank { "智能体" } }
    } else {
        senderName.ifBlank { shortGroupNode(senderNodeId) }
    }

@Composable
internal fun GroupChatRosterSection(
    meta: GroupListMetaData,
    onOpenGroup: (GroupItemData) -> Unit,
    onScanClick: () -> Unit,
    onCreateClick: () -> Unit,
    onJoinClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        WorkbenchSectionHeader(
            title = "端到端群聊",
            count = meta.groups.size.takeIf { it > 0 },
            trailing = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .bouncyClickable(pressedScale = 0.90f, onClick = onScanClick),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_scan),
                            contentDescription = "扫码加群",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                    Text(
                        text = "加入",
                        color = colors.mutedForeground,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(8.dp))
                            .bouncyClickable(pressedScale = 0.94f, onClick = onJoinClick)
                            .padding(horizontal = 8.dp, vertical = 5.dp),
                    )
                    Text(
                        text = "+ 新建",
                        color = colors.brandBright,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier
                            .clip(RoundedCornerShape(8.dp))
                            .bouncyClickable(pressedScale = 0.94f, onClick = onCreateClick)
                            .padding(horizontal = 8.dp, vertical = 5.dp),
                    )
                }
            },
        )

        WorkbenchGroupedSurface {
            if (meta.groups.isEmpty()) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .bouncyClickable(pressedScale = 0.99f, onClick = onCreateClick)
                        .padding(horizontal = 14.dp, vertical = 12.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.muted.copy(alpha = 0.8f)),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_users),
                            contentDescription = null,
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                    Text(
                        text = "暂无群聊 · 扫码、加入或新建端到端群聊",
                        color = colors.mutedForeground,
                        fontSize = 13.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_right),
                        contentDescription = null,
                        tint = colors.extraMuted.copy(alpha = 0.7f),
                        modifier = Modifier.size(15.dp),
                    )
                }
            } else {
                val sortedGroups = remember(meta.groups, meta.pinnedGroups) {
                    meta.groups.sortedWith(
                        compareByDescending<GroupItemData> { if (it.isAccountMeshAll) 1 else 0 }
                            .thenByDescending { if (meta.pinnedGroups.contains(it.id)) 1 else 0 }
                            .thenByDescending { if (it.isDefault) 1 else 0 }
                            .thenByDescending { it.updatedAt },
                    )
                }
                sortedGroups.forEachIndexed { idx, g ->
                    val readSeq = meta.readSeqs[g.id] ?: 0L
                    val unread = (g.latestSeq - readSeq).coerceAtLeast(0L)
                    val encrypted = meta.e2eeGroups.contains(g.id)
                    val muted = meta.mutedGroups.contains(g.id)
                    val avatarMembers = meta.avatars[g.id].orEmpty()
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .bouncyClickable(pressedScale = 0.99f) { onOpenGroup(g) }
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            GroupAvatar(
                                members = avatarMembers,
                                fallbackName = g.name,
                                fallbackSeed = g.id,
                                size = 44.dp,
                            )
                            if (encrypted) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .align(Alignment.BottomEnd)
                                        .size(16.dp)
                                        .clip(CircleShape)
                                        .background(colors.statusOnline)
                                        .border(1.5.dp, colors.card, CircleShape),
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_shield_check),
                                        contentDescription = "已加密",
                                        tint = Color.White,
                                        modifier = Modifier.size(9.dp),
                                    )
                                }
                            }
                        }
                        Column(
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    text = g.name,
                                    color = colors.foreground,
                                    fontSize = 15.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f, fill = false),
                                )
                                val badgeLabel = when {
                                    g.isAccountMeshAll -> "组网全员"
                                    g.isLocalOnly -> "本地"
                                    g.isDefault -> "官方"
                                    else -> ""
                                }
                                if (badgeLabel.isNotBlank()) {
                                    Text(
                                        text = badgeLabel,
                                        color = colors.brandBright,
                                        fontSize = 10.sp,
                                        fontWeight = FontWeight.SemiBold,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(999.dp))
                                            .background(colors.brand.copy(alpha = 0.13f))
                                            .padding(horizontal = 6.dp, vertical = 1.dp),
                                    )
                                }
                            }
                            Text(
                                text = buildString {
                                    if (g.isLocalOnly) {
                                        append("本地多智能体群")
                                    } else {
                                        append("${g.memberCount} 成员")
                                        if (encrypted) append(" · 端到端加密")
                                    }
                                    if (g.description.isNotBlank()) append(" · ${g.description}")
                                },
                                color = colors.mutedForeground,
                                fontSize = 13.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (unread > 0) {
                            if (muted) {
                                Box(
                                    modifier = Modifier
                                        .size(8.dp)
                                        .clip(CircleShape)
                                        .background(colors.mutedForeground.copy(alpha = 0.65f)),
                                )
                            } else {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(999.dp))
                                        .background(colors.destructive)
                                        .padding(horizontal = 6.5.dp, vertical = 2.dp),
                                ) {
                                    Text(
                                        text = if (unread > 99) "99+" else "$unread",
                                        color = Color.White,
                                        fontSize = 10.5.sp,
                                        fontWeight = FontWeight.Bold,
                                    )
                                }
                            }
                        }
                    }
                    if (idx < sortedGroups.lastIndex) {
                        WorkbenchInsetDivider(startIndent = 70.dp)
                    }
                }
            }
        }
    }
}

private object GroupImageCache {
    private val map = ConcurrentHashMap<String, Bitmap>()
    fun get(key: String): Bitmap? = map[key]
    fun put(key: String, bmp: Bitmap) {
        if (map.size > 36) map.clear()
        map[key] = bmp
    }
}

private fun decodeScaledGroupBitmap(bytes: ByteArray, maxDim: Int = 1280): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    var sample = 1
    val largest = maxOf(bounds.outWidth, bounds.outHeight)
    while (largest > 0 && largest / sample > maxDim) {
        sample *= 2
    }
    val opts = BitmapFactory.Options().apply { inSampleSize = sample }
    return runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts) }.getOrNull()
}

private fun groupFileBadgeInfo(fileName: String, mimeType: String): Pair<String, Color> {
    val lower = fileName.trim().lowercase()
    val mime = mimeType.trim().lowercase()
    val ext = lower.substringAfterLast('.', "")
    return when {
        mime.startsWith("image/") || ext in setOf("png", "jpg", "jpeg", "webp", "gif", "svg") ->
            (ext.ifBlank { "IMG" }.uppercase().take(4)) to Color(0xFF8B5CF6)
        ext in setOf("xlsx", "xls", "csv", "tsv") || mime.contains("spreadsheet") || mime.contains("excel") ->
            (ext.ifBlank { "XLS" }.uppercase()) to Color(0xFF10B981)
        ext == "pdf" || mime == "application/pdf" ->
            "PDF" to Color(0xFFF43F5E)
        ext in setOf("docx", "doc") ->
            ext.uppercase() to Color(0xFF0EA5E9)
        ext in setOf("pptx", "ppt") ->
            ext.uppercase() to Color(0xFFF59E0B)
        ext in setOf("zip", "tar", "tgz", "gz", "7z") || lower.endsWith(".tar.gz") ->
            (if (lower.endsWith(".tar.gz")) "TGZ" else ext.uppercase()) to Color(0xFFF97316)
        ext in setOf("md", "markdown", "json", "txt", "log", "sql", "py", "rs", "ts", "js", "html") || mime.startsWith("text/") ->
            (ext.ifBlank { "TXT" }.uppercase().take(4)) to Color(0xFF6366F1)
        else -> (ext.ifBlank { "FILE" }.uppercase().take(4)) to Color(0xFF64748B)
    }
}

private fun formatGroupFileSize(bytes: Long): String {
    if (bytes < 1024L) return "${bytes.coerceAtLeast(0L)} B"
    if (bytes < 1024L * 1024L) return String.format("%.1f KB", bytes / 1024.0)
    if (bytes < 1024L * 1024L * 1024L) return String.format("%.1f MB", bytes / (1024.0 * 1024.0))
    return String.format("%.2f GB", bytes / (1024.0 * 1024.0 * 1024.0))
}

private suspend fun readPickedUri(context: Context, uri: Uri): Result<Triple<String, String, ByteArray>> =
    withContext(Dispatchers.IO) {
        runCatching {
            val cr = context.contentResolver
            var name = "file.bin"
            cr.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) {
                        val v = c.getString(idx)
                        if (!v.isNullOrBlank()) name = v
                    }
                }
            }
            val mime = cr.getType(uri).orEmpty().ifBlank { "application/octet-stream" }
            val bytes = cr.openInputStream(uri)?.use { it.readBytes() }
                ?: error("无法读取所选文件")
            if (bytes.isEmpty()) error("不能上传空文件")
            if (bytes.size > 100 * 1024 * 1024) error("单文件不能超过 100 MB")
            Triple(name, mime, bytes)
        }
    }

private suspend fun saveFileToDownloads(
    context: Context,
    fileName: String,
    mimeType: String,
    bytes: ByteArray,
): Result<String> = withContext(Dispatchers.IO) {
    runCatching {
        val safeName = fileName.replace(Regex("[/\\\\\\u0000]"), "_").ifBlank { "download.bin" }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, safeName)
                put(MediaStore.Downloads.MIME_TYPE, mimeType.ifBlank { "application/octet-stream" })
                put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/Astmora")
            }
            val uri = context.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: error("无法创建下载文件")
            context.contentResolver.openOutputStream(uri)?.use { it.write(bytes) }
                ?: error("无法写入下载文件")
            "Downloads/Astmora/$safeName"
        } else {
            val dir = File(
                context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: context.cacheDir,
                "Astmora",
            )
            dir.mkdirs()
            val out = File(dir, safeName)
            out.writeBytes(bytes)
            out.absolutePath
        }
    }
}

private enum class AndroidInspectorTab {
    Files,
    Agents,
    Members,
    Settings,
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class)
@Composable
internal fun GroupChatOverlayScreen(
    group: GroupItemData,
    onBack: () -> Unit,
    onGroupsChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()
    val imeVisible = WindowInsets.isImeVisible

    var displayGroupName by remember(group.id) { mutableStateOf(group.name) }
    var displayGroupDesc by remember(group.id) { mutableStateOf(group.description) }
    var announcementDismissed by remember(group.id) { mutableStateOf(false) }
    var page by remember(group.id) { mutableStateOf<GroupEventsPageData?>(null) }
    var members by remember(group.id) { mutableStateOf<List<GroupMemberItem>>(emptyList()) }
    var groupAgents by remember(group.id) { mutableStateOf<List<GroupAgentItem>>(emptyList()) }
    var groupFilesPage by remember(group.id) { mutableStateOf(GroupFilesPageData(group.id)) }
    var localAgents by remember(group.id) { mutableStateOf<List<AgentSummary>>(emptyList()) }
    var typingAgents by remember(group.id) { mutableStateOf<Map<String, GroupActiveTypingItem>>(emptyMap()) }
    var requests by remember(group.id) { mutableStateOf<List<GroupJoinRequestItem>>(emptyList()) }
    var loading by remember(group.id) { mutableStateOf(true) }
    var loadingOlder by remember(group.id) { mutableStateOf(false) }
    var error by remember(group.id) { mutableStateOf("") }
    var draft by remember(group.id) { mutableStateOf("") }
    var selectedMentions by remember(group.id) { mutableStateOf<List<GroupMentionTarget>>(emptyList()) }
    var pendingAttachments by remember(group.id) { mutableStateOf<List<PendingGroupAttachmentAndroid>>(emptyList()) }
    var uploadingSpaceFile by remember(group.id) { mutableStateOf(false) }
    var previewImageFile by remember(group.id) { mutableStateOf<GroupFileItem?>(null) }
    var previewImageBitmap by remember(group.id) { mutableStateOf<Bitmap?>(null) }
    var previewFileData by remember(group.id) { mutableStateOf<GroupFilePreviewData?>(null) }
    var previewFileLoading by remember(group.id) { mutableStateOf(false) }
    var previewFileError by remember(group.id) { mutableStateOf("") }
    var replyTo by remember(group.id) { mutableStateOf<GroupReplyTarget?>(null) }
    var sending by remember(group.id) { mutableStateOf(false) }
    var inviteDialog by remember(group.id) { mutableStateOf<GroupInviteData?>(null) }
    var inspectorOpen by remember(group.id) { mutableStateOf(false) }
    var inspectorTab by remember(group.id) { mutableStateOf(AndroidInspectorTab.Agents) }
    var actionTarget by remember(group.id) { mutableStateOf<GroupMessageItem?>(null) }
    var highlightedSeq by remember(group.id) { mutableStateOf<Long?>(null) }
    var retryingKey by remember(group.id) { mutableStateOf<String?>(null) }
    var reloadSeq by remember(group.id) { mutableIntStateOf(0) }
    var unseenCount by remember(group.id) { mutableIntStateOf(0) }
    var prevLastSeq by remember(group.id) { mutableStateOf(0L) }
    var initialReadSeq by remember(group.id) { mutableStateOf<Long?>(null) }
    var initialScrollDone by remember(group.id) { mutableStateOf(false) }
    var activeVoiceRoom by remember(group.id) { mutableStateOf<GroupVoiceRoomState?>(null) }
    var voicePickerOpen by remember(group.id) { mutableStateOf(false) }
    var voiceSheetOpen by remember(group.id) { mutableStateOf(false) }
    var voiceMinimized by remember(group.id) { mutableStateOf(false) }
    var searchOpen by remember(group.id) { mutableStateOf(false) }
    var searchQuery by remember(group.id) { mutableStateOf("") }

    LaunchedEffect(group.id, reloadSeq, voiceSheetOpen) {
        if (!group.isLocalOnly) {
            activeVoiceRoom = GroupVoiceApi.fetchRoom(group.id)
        }
    }
    LaunchedEffect(group.id) {
        if (group.isLocalOnly) return@LaunchedEffect
        while (true) {
            delay(12_000)
            activeVoiceRoom = GroupVoiceApi.fetchRoom(group.id)
        }
    }

    val composeFilePicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            readPickedUri(context, uri).fold(
                onSuccess = { (name, mime, bytes) ->
                    if (pendingAttachments.size >= 6) {
                        Toast.makeText(context, "单条消息最多附带 6 个文件", Toast.LENGTH_SHORT).show()
                    } else {
                        pendingAttachments = pendingAttachments + PendingGroupAttachmentAndroid(
                            key = "local:${System.nanoTime()}:$name",
                            name = name,
                            mimeType = mime,
                            sizeBytes = bytes.size.toLong(),
                            localBytes = bytes,
                        )
                    }
                },
                onFailure = {
                    Toast.makeText(context, it.message ?: "读取文件失败", Toast.LENGTH_SHORT).show()
                },
            )
        }
    }

    val spaceFilePicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        uploadingSpaceFile = true
        scope.launch {
            readPickedUri(context, uri).fold(
                onSuccess = { (name, mime, bytes) ->
                    GroupChatApi.uploadFile(group.id, name, mime, bytes).fold(
                        onSuccess = {
                            Toast.makeText(context, "已加密上传到群空间：$name", Toast.LENGTH_SHORT).show()
                            reloadSeq += 1
                        },
                        onFailure = {
                            Toast.makeText(context, it.message ?: "上传失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                },
                onFailure = {
                    Toast.makeText(context, it.message ?: "读取文件失败", Toast.LENGTH_SHORT).show()
                },
            )
            uploadingSpaceFile = false
        }
    }

    fun attachSpaceFile(file: GroupFileItem) {
        if (pendingAttachments.any { it.spaceFile?.id == file.id }) return
        if (pendingAttachments.size >= 6) {
            Toast.makeText(context, "单条消息最多附带 6 个文件", Toast.LENGTH_SHORT).show()
            return
        }
        pendingAttachments = pendingAttachments + PendingGroupAttachmentAndroid(
            key = "space:${file.id}",
            name = file.fileName,
            mimeType = file.mimeType,
            sizeBytes = file.sizeBytes,
            spaceFile = file,
        )
        Toast.makeText(context, "已引用「${file.fileName}」，可直接 @智能体 分析", Toast.LENGTH_SHORT).show()
    }

    fun openImagePreview(file: GroupFileItem) {
        previewImageFile = file
        previewFileData = null
        previewFileError = ""
        val cacheKey = "${group.id}:${file.id}"
        previewImageBitmap = if (file.isImage) GroupImageCache.get(cacheKey) else null
        if (file.isImage && !file.locked) {
            previewFileLoading = previewImageBitmap == null
            if (previewImageBitmap == null) {
                scope.launch {
                    GroupChatApi.downloadFileBytes(group.id, file.id).fold(
                        onSuccess = { bytes ->
                            val bmp = withContext(Dispatchers.Default) {
                                decodeScaledGroupBitmap(bytes, maxDim = 2048)
                            }
                            if (bmp != null) {
                                GroupImageCache.put(cacheKey, bmp)
                                if (previewImageFile?.id == file.id) {
                                    previewImageBitmap = bmp
                                }
                            }
                        },
                        onFailure = {
                            if (previewImageFile?.id == file.id) {
                                previewFileError = it.message ?: "图片加载失败"
                            }
                        },
                    )
                    if (previewImageFile?.id == file.id) previewFileLoading = false
                }
            }
        } else {
            previewFileLoading = true
            scope.launch {
                GroupChatApi.getFilePreview(group.id, file.id).fold(
                    onSuccess = { data ->
                        if (previewImageFile?.id == file.id) {
                            previewFileData = data
                        }
                    },
                    onFailure = {
                        if (previewImageFile?.id == file.id) {
                            previewFileError = it.message ?: "预览加载失败"
                        }
                    },
                )
                if (previewImageFile?.id == file.id) previewFileLoading = false
            }
        }
    }

    fun downloadAndSaveFile(file: GroupFileItem) {
        scope.launch {
            Toast.makeText(context, "正在解密下载 ${file.fileName}…", Toast.LENGTH_SHORT).show()
            GroupChatApi.downloadFileBytes(group.id, file.id).fold(
                onSuccess = { bytes ->
                    saveFileToDownloads(context, file.fileName, file.mimeType, bytes).fold(
                        onSuccess = { dest ->
                            Toast.makeText(context, "已保存到 $dest", Toast.LENGTH_LONG).show()
                        },
                        onFailure = {
                            Toast.makeText(context, it.message ?: "保存失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                },
                onFailure = {
                    Toast.makeText(context, it.message ?: "下载失败", Toast.LENGTH_SHORT).show()
                },
            )
        }
    }

    DisposableEffect(group.id) {
        val unsubscribe = GroupWsBus.subscribeSignals { sig ->
            if (sig.groupId == group.id || sig.groupId.isEmpty()) {
                if (sig.event == "agent_typing" && sig.agentId.isNotBlank()) {
                    val cleanNode = sig.nodeId.trim()
                    val tKey = if (cleanNode.isNotEmpty()) "$cleanNode:${sig.agentId}" else "local:${sig.agentId}"
                    typingAgents = if (sig.typing == true) {
                        val prev = typingAgents[tKey]
                        val parsedStart = parseIsoMillis(sig.startedAt)
                        typingAgents + (
                            tKey to GroupActiveTypingItem(
                                key = tKey,
                                agentId = sig.agentId,
                                agentName = sig.agentName.ifBlank { prev?.agentName.orEmpty().ifBlank { sig.agentId } },
                                nodeId = cleanNode,
                                searchCount = sig.searchCount ?: (prev?.searchCount ?: 0),
                                toolCount = sig.toolCount ?: (prev?.toolCount ?: 0),
                                activeTool = sig.activeTool.ifBlank { prev?.activeTool.orEmpty() },
                                toolPreview = sig.toolPreview.ifBlank { prev?.toolPreview.orEmpty() },
                                startedAtMs = when {
                                    parsedStart > 0L -> parsedStart
                                    prev != null && prev.startedAtMs > 0L -> prev.startedAtMs
                                    else -> System.currentTimeMillis()
                                },
                            )
                        )
                    } else {
                        reloadSeq += 1
                        if (cleanNode.isEmpty()) {
                            typingAgents - tKey
                        } else {
                            typingAgents - tKey - "local:${sig.agentId}"
                        }
                    }
                } else {
                    reloadSeq += 1
                }
            }
        }
        onDispose { unsubscribe() }
    }

    LaunchedEffect(group.id) {
        while (true) {
            delay(15_000)
            reloadSeq += 1
        }
    }

    LaunchedEffect(group.id, reloadSeq) {
        if (page == null) loading = true
        coroutineScope {
            val eventsJob = async { GroupChatApi.getEvents(group.id, afterSeq = 0L, beforeSeq = null, limit = 80) }
            val membersJob = async { GroupChatApi.listMembers(group.id) }
            val agentsJob = async { GroupChatApi.listAgents(group.id) }
            val filesJob = async { GroupChatApi.listFiles(group.id) }
            val reqsJob = async {
                if (group.isLocalOnly) Result.success(emptyList()) else GroupChatApi.listJoinRequests(group.id)
            }
            eventsJob.await().fold(
                onSuccess = { data ->
                    val prevPage = page
                    val mergedPage = if (prevPage != null && prevPage.events.isNotEmpty() && data.events.isNotEmpty()) {
                        val prevOldest = prevPage.events.first().seq
                        val freshOldest = data.events.first().seq
                        if (prevOldest < freshOldest) {
                            val bySeq = linkedMapOf<Long, GroupMessageItem>()
                            prevPage.events.forEach { bySeq[it.seq] = it }
                            data.events.forEach { bySeq[it.seq] = it }
                            val merged = bySeq.values.sortedBy { it.seq }
                            data.copy(
                                events = merged,
                                hasMore = if (merged.firstOrNull()?.seq?.let { it <= 1L } == true) false else prevPage.hasMore,
                            )
                        } else {
                            data
                        }
                    } else {
                        data
                    }
                    if (initialReadSeq == null && mergedPage.events.isNotEmpty()) {
                        initialReadSeq = if (mergedPage.readSeq in 1L until mergedPage.latestSeq) mergedPage.readSeq else 0L
                    }
                    page = mergedPage
                    error = ""
                    if (mergedPage.latestSeq > mergedPage.readSeq && mergedPage.latestSeq > 0L) {
                        GroupChatApi.markRead(group.id, mergedPage.latestSeq)
                        onGroupsChanged()
                    }
                },
                onFailure = { err ->
                    error = err.message ?: "读取群消息失败"
                },
            )
            membersJob.await().onSuccess { members = it }
            agentsJob.await().onSuccess { groupAgents = it }
            filesJob.await().onSuccess { groupFilesPage = it }
            reqsJob.await().onSuccess { requests = it.filter { r -> r.status == "pending" } }
        }
        loading = false
    }

    fun loadOlderEvents() {
        val cur = page ?: return
        val oldestSeq = cur.events.firstOrNull()?.seq ?: return
        if (!cur.hasMore || oldestSeq <= 1L || loadingOlder) return
        loadingOlder = true
        scope.launch {
            GroupChatApi.getEvents(group.id, afterSeq = 0L, beforeSeq = oldestSeq, limit = 80).fold(
                onSuccess = { older ->
                    val currentPage = page ?: cur
                    val bySeq = linkedMapOf<Long, GroupMessageItem>()
                    older.events.forEach { bySeq[it.seq] = it }
                    currentPage.events.forEach { bySeq[it.seq] = it }
                    val merged = bySeq.values.sortedBy { it.seq }
                    page = currentPage.copy(
                        latestSeq = maxOf(currentPage.latestSeq, older.latestSeq),
                        hasMore = older.hasMore && (merged.firstOrNull()?.seq ?: 0L) > 1L,
                        events = merged,
                    )
                },
                onFailure = { err ->
                    Toast.makeText(context, err.message ?: "加载更早消息失败", Toast.LENGTH_SHORT).show()
                },
            )
            loadingOlder = false
        }
    }

    LaunchedEffect(inspectorOpen) {
        if (inspectorOpen) {
            WorkbenchApi.agents().onSuccess { localAgents = it }
        }
    }

    val events = page?.events.orEmpty()
    val failedTurns = page?.failedTurns.orEmpty()
    val pendingTurns = page?.pendingTurns.orEmpty()
    val backgroundTasks = page?.backgroundTasks.orEmpty()
    val eventsBySeq = remember(events) { events.associateBy { it.seq } }
    val lastEventSeq = events.lastOrNull()?.seq ?: 0L
    val selfNodeId = page?.selfNodeId.orEmpty()
    val selfDeviceName = page?.selfDeviceName.orEmpty()
    val hasKey = page?.hasKey ?: true

    val activeTypingAgents = remember(pendingTurns, typingAgents, selfNodeId, groupAgents, members) {
        buildMap<String, GroupActiveTypingItem> {
            fun resolveHost(nodeId: String, agentId: String): String {
                if (nodeId.isBlank()) return ""
                return groupAgents.find { it.nodeId == nodeId && it.agentId == agentId }?.deviceName?.takeIf { it.isNotBlank() }
                    ?: members.find { it.nodeId == nodeId }?.deviceName.orEmpty()
            }
            fun putEntry(
                agentId: String,
                agentName: String,
                nodeId: String,
                searchCount: Int = 0,
                toolCount: Int = 0,
                activeTool: String = "",
                toolPreview: String = "",
                startedAtMs: Long = 0L,
            ) {
                val cleanNode = nodeId.trim()
                val remote = cleanNode.isNotEmpty() && (selfNodeId.isBlank() || cleanNode != selfNodeId)
                val key = if (remote) "$cleanNode:$agentId" else "local:$agentId"
                val prev = this[key]
                val mergedStart = when {
                    prev != null && prev.startedAtMs > 0L && startedAtMs > 0L -> minOf(prev.startedAtMs, startedAtMs)
                    startedAtMs > 0L -> startedAtMs
                    prev != null -> prev.startedAtMs
                    else -> 0L
                }
                put(
                    key,
                    GroupActiveTypingItem(
                        key = key,
                        agentId = agentId,
                        agentName = agentName.ifBlank { prev?.agentName.orEmpty().ifBlank { agentId } },
                        nodeId = cleanNode,
                        isRemote = remote,
                        hostName = if (remote) resolveHost(cleanNode, agentId) else "",
                        searchCount = maxOf(prev?.searchCount ?: 0, searchCount),
                        toolCount = maxOf(prev?.toolCount ?: 0, toolCount),
                        activeTool = activeTool.ifBlank { prev?.activeTool.orEmpty() },
                        toolPreview = toolPreview.ifBlank { prev?.toolPreview.orEmpty() },
                        startedAtMs = mergedStart,
                    ),
                )
            }
            pendingTurns.forEach {
                val parsedStart = parseIsoMillis(it.startedAt).takeIf { ms -> ms > 0L }
                    ?: parseIsoMillis(it.createdAt)
                putEntry(
                    agentId = it.agentId,
                    agentName = it.agentName,
                    nodeId = it.nodeId,
                    searchCount = it.searchCount,
                    toolCount = it.toolCount,
                    activeTool = it.activeTool,
                    toolPreview = it.toolPreview,
                    startedAtMs = parsedStart,
                )
            }
            typingAgents.values.forEach {
                putEntry(
                    agentId = it.agentId,
                    agentName = it.agentName,
                    nodeId = it.nodeId,
                    searchCount = it.searchCount,
                    toolCount = it.toolCount,
                    activeTool = it.activeTool,
                    toolPreview = it.toolPreview,
                    startedAtMs = it.startedAtMs,
                )
            }
        }
    }
    val resolvedReplyKeys = remember(events) {
        buildSet {
            events.forEach { ev ->
                if (ev.senderType == "agent" && ev.turnStatus != "failed" && ev.senderAgentId.isNotBlank() && ev.replyToSeq != null) {
                    add("${ev.senderAgentId}:${ev.replyToSeq}")
                }
            }
        }
    }
    val failedNoticeKeys = remember(events) {
        buildSet {
            events.forEach { ev ->
                if (ev.senderType == "agent" && ev.turnStatus == "failed" && ev.senderAgentId.isNotBlank() && ev.replyToSeq != null) {
                    add("${ev.senderAgentId}:${ev.replyToSeq}")
                }
            }
        }
    }
    val failedTurnsBySeq = remember(failedTurns, resolvedReplyKeys, failedNoticeKeys) {
        failedTurns
            .filter {
                val k = "${it.agentId}:${it.triggerSeq}"
                k !in resolvedReplyKeys && k !in failedNoticeKeys
            }
            .groupBy { it.triggerSeq }
    }

    val chatScrolled by remember {
        derivedStateOf {
            listState.firstVisibleItemIndex > 0 || listState.firstVisibleItemScrollOffset > 8
        }
    }

    val isNearBottom by remember {
        derivedStateOf {
            val layout = listState.layoutInfo
            val total = layout.totalItemsCount
            if (total == 0) return@derivedStateOf true
            val lastVisible = layout.visibleItemsInfo.lastOrNull()?.index ?: 0
            lastVisible >= total - 2
        }
    }

    LaunchedEffect(isNearBottom) {
        if (isNearBottom) unseenCount = 0
    }

    LaunchedEffect(group.id, lastEventSeq, activeTypingAgents.size, backgroundTasks.size) {
        if (events.isEmpty()) return@LaunchedEffect
        val headerOffset = if (page?.hasMore == true) 1 else 0
        val targetIndex = (headerOffset + events.size + activeTypingAgents.size + backgroundTasks.size - 1).coerceAtLeast(0)
        if (!initialScrollDone) {
            initialScrollDone = true
            prevLastSeq = lastEventSeq
            runCatching { listState.scrollToItem(targetIndex) }
            return@LaunchedEffect
        }
        if (lastEventSeq > prevLastSeq) {
            val delta = events.count { it.seq > prevLastSeq }
            prevLastSeq = lastEventSeq
            if (isNearBottom) {
                runCatching { listState.animateScrollToItem(targetIndex) }
            } else if (delta > 0) {
                unseenCount += delta
            }
        } else if ((activeTypingAgents.isNotEmpty() || backgroundTasks.isNotEmpty()) && isNearBottom) {
            runCatching { listState.animateScrollToItem(targetIndex) }
        }
    }

    fun triggerRetry(seq: Long, agentId: String? = null) {
        val key = "$seq:${agentId.orEmpty()}"
        if (retryingKey != null) return
        haptics.tick()
        retryingKey = key
        scope.launch {
            GroupChatApi.retryEvent(group.id, seq, agentId).fold(
                onSuccess = { retried ->
                    if (!agentId.isNullOrBlank()) {
                        val name = groupAgents.find { it.nodeId == selfNodeId && it.agentId == agentId }?.displayName ?: agentId
                        val tKey = "local:$agentId"
                        typingAgents = typingAgents + (
                            tKey to GroupActiveTypingItem(
                                key = tKey,
                                agentId = agentId,
                                agentName = name,
                            )
                        )
                    } else if (retried.isNotEmpty()) {
                        val extra = retried.associate { aid ->
                            val name = groupAgents.find { it.nodeId == selfNodeId && it.agentId == aid }?.displayName ?: aid
                            val tKey = "local:$aid"
                            tKey to GroupActiveTypingItem(
                                key = tKey,
                                agentId = aid,
                                agentName = name,
                            )
                        }
                        typingAgents = typingAgents + extra
                    }
                    reloadSeq += 1
                    Toast.makeText(context, "已触发重新处理", Toast.LENGTH_SHORT).show()
                },
                onFailure = { err ->
                    Toast.makeText(context, err.message ?: "重试失败", Toast.LENGTH_SHORT).show()
                },
            )
            retryingKey = null
        }
    }

    val allCandidates = remember(groupAgents, members, selfNodeId) {
        val agentTargets = groupAgents.map { a ->
            GroupMentionTarget(
                key = "agent:${a.nodeId}:${a.agentId}",
                label = a.displayName,
                hostName = a.deviceName.ifBlank { shortGroupNode(a.nodeId) },
                role = a.role,
                nodeId = a.nodeId,
                agentId = a.agentId,
                isAgent = true,
                online = a.online,
            )
        }
        val peerTargets = members
            .filter { it.nodeId != selfNodeId }
            .sortedByDescending { it.online }
            .map { m ->
                GroupMentionTarget(
                    key = "node:${m.nodeId}",
                    label = m.deviceName.ifBlank { shortGroupNode(m.nodeId) },
                    nodeId = m.nodeId,
                    isAgent = false,
                    online = m.online,
                )
            }
        agentTargets + peerTargets
    }

    val inlineMention = remember(draft) { detectAndroidInlineMention(draft) }
    val mentionMenuOpen = inlineMention != null
    val filteredCandidates = remember(allCandidates, inlineMention) {
        val q = inlineMention?.query?.trim()?.lowercase().orEmpty()
        if (q.isEmpty()) allCandidates
        else allCandidates.filter {
            it.label.lowercase().contains(q) ||
                it.hostName.lowercase().contains(q) ||
                (it.agentId?.lowercase()?.contains(q) == true)
        }
    }

    fun pickMention(target: GroupMentionTarget, replaceInline: Boolean) {
        haptics.tick()
        if (selectedMentions.none { it.key == target.key }) {
            selectedMentions = selectedMentions + target
        }
        val token = "@${target.label} "
        draft = if (replaceInline && inlineMention != null) {
            draft.substring(0, inlineMention.start) + token
        } else {
            if (draft.contains("@${target.label}")) draft
            else {
                val sep = if (draft.isNotEmpty() && !draft.last().isWhitespace()) " " else ""
                draft + sep + token
            }
        }
    }

    fun quoteEvent(ev: GroupMessageItem) {
        haptics.tick()
        val isAgent = ev.senderType == "agent"
        replyTo = GroupReplyTarget(
            seq = ev.seq,
            senderLabel = ev.senderDisplayName(),
            excerpt = singleLineGroupExcerpt(ev.body, 64),
            isAgent = isAgent,
            nodeId = ev.senderNodeId,
            agentId = ev.senderAgentId,
        )
        if (isAgent && ev.senderAgentId.isNotBlank()) {
            val matched = allCandidates.find { it.isAgent && it.nodeId == ev.senderNodeId && it.agentId == ev.senderAgentId }
            if (matched != null && selectedMentions.none { it.key == matched.key }) {
                selectedMentions = selectedMentions + matched
            }
        }
    }

    fun mentionSender(ev: GroupMessageItem) {
        val key = ev.senderIdentityKey()
        val matched = allCandidates.find { it.key == key }
        if (matched != null) {
            pickMention(matched, replaceInline = false)
        } else if (ev.senderType == "agent" && ev.senderAgentId.isNotBlank()) {
            pickMention(
                GroupMentionTarget(
                    key = key,
                    label = ev.senderDisplayName(),
                    hostName = ev.senderName.ifBlank { shortGroupNode(ev.senderNodeId) },
                    nodeId = ev.senderNodeId,
                    agentId = ev.senderAgentId,
                    isAgent = true,
                ),
                replaceInline = false,
            )
        } else if (ev.senderNodeId != selfNodeId) {
            pickMention(
                GroupMentionTarget(
                    key = key,
                    label = ev.senderDisplayName(),
                    nodeId = ev.senderNodeId,
                    isAgent = false,
                ),
                replaceInline = false,
            )
        }
    }

    fun jumpToSeq(targetSeq: Long) {
        val headerOffset = if (page?.hasMore == true) 1 else 0
        val idx = events.indexOfFirst { it.seq == targetSeq }
        if (idx >= 0) {
            scope.launch {
                runCatching { listState.animateScrollToItem(headerOffset + idx) }
                highlightedSeq = targetSeq
                delay(1600)
                if (highlightedSeq == targetSeq) highlightedSeq = null
            }
        }
    }

    val headerAvatarMembers = remember(groupAgents, members) {
        buildList {
            for (ga in groupAgents) {
                if (size >= 9) break
                add(ga.agentId to ga.displayName)
            }
            for (m in members) {
                if (size >= 9) break
                add(m.nodeId to m.deviceName.ifBlank { m.nodeId })
            }
        }
    }

    val searchHits = remember(searchOpen, searchQuery, events) {
        val q = searchQuery.trim().lowercase()
        if (!searchOpen || q.isEmpty()) {
            emptyList()
        } else {
            events.filter { ev ->
                ev.kind == "message" &&
                    ev.e2eeStatus != "locked" &&
                    ev.e2eeStatus != "decrypt_failed" &&
                    (ev.body.lowercase().contains(q) || ev.senderDisplayName().lowercase().contains(q))
            }.reversed()
        }
    }

    BackHandler(enabled = true) {
        when {
            previewImageFile != null -> {
                previewImageFile = null
                previewImageBitmap = null
            }
            actionTarget != null -> actionTarget = null
            inspectorOpen -> inspectorOpen = false
            inviteDialog != null -> inviteDialog = null
            searchOpen -> {
                searchOpen = false
                searchQuery = ""
            }
            mentionMenuOpen -> {
                // Trim trailing @query to close autocomplete cleanly
                val m = inlineMention
                if (m != null && m.start in 0..draft.length) {
                    draft = draft.substring(0, m.start)
                }
            }
            else -> onBack()
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.chat),
    ) {
        // Calm Mobile Header (matching Astmora 1v1 PhoneBar)
        PhoneBar(
            surface = colors.chat,
            bottomBorder = chatScrolled,
            title = displayGroupName,
            subtitle = buildString {
                if (group.isLocalOnly) {
                    append("本地群聊")
                    if (groupAgents.isNotEmpty()) append(" · ${groupAgents.size} 智能体")
                } else {
                    append("${members.size.takeIf { it > 0 } ?: group.memberCount} 人")
                    if (groupAgents.isNotEmpty()) append(" · ${groupAgents.size} 智能体")
                    if (!hasKey && !group.isOpenPublic) append(" · 缺少密钥")
                }
            },
            onTitle = {
                haptics.tick()
                inspectorTab = if (requests.isNotEmpty()) AndroidInspectorTab.Members else AndroidInspectorTab.Agents
                inspectorOpen = true
            },
            navigation = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.padding(end = 6.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(CircleShape)
                            .background(colors.muted.copy(alpha = 0.62f))
                            .bouncyClickable(pressedScale = 0.90f, onClick = onBack),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_chevron_left),
                            contentDescription = "返回",
                            tint = colors.foreground,
                            modifier = Modifier.size(17.dp),
                        )
                    }
                    GroupAvatar(
                        members = headerAvatarMembers,
                        fallbackName = displayGroupName,
                        fallbackSeed = group.id,
                        size = 30.dp,
                    )
                }
            },
            actions = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    WorkbenchBarIconButton(
                        iconRes = R.drawable.ic_lucide_search,
                        contentDescription = "搜索消息",
                        active = searchOpen,
                        size = 34.dp,
                        iconSize = 16.dp,
                        onClick = {
                            haptics.tick()
                            searchOpen = !searchOpen
                            if (!searchOpen) searchQuery = ""
                        },
                    )
                    if (!group.isLocalOnly) {
                        WorkbenchBarIconButton(
                            iconRes = R.drawable.ic_lucide_phone,
                            contentDescription = "群语音通话",
                            active = activeVoiceRoom != null || voiceSheetOpen,
                            badgeDot = activeVoiceRoom != null || voiceSheetOpen,
                            size = 34.dp,
                            iconSize = 16.dp,
                            onClick = {
                                haptics.tick()
                                if (voiceSheetOpen) {
                                    voiceMinimized = false
                                } else if (activeVoiceRoom != null) {
                                    voiceMinimized = false
                                    voiceSheetOpen = true
                                } else {
                                    voicePickerOpen = true
                                }
                            },
                        )
                    }
                    WorkbenchBarIconButton(
                        iconRes = R.drawable.ic_lucide_folder,
                        contentDescription = "群空间文件",
                        size = 34.dp,
                        iconSize = 16.dp,
                        onClick = {
                            haptics.tick()
                            inspectorTab = AndroidInspectorTab.Files
                            inspectorOpen = true
                        },
                    )
                    WorkbenchBarIconButton(
                        iconRes = R.drawable.ic_lucide_users,
                        contentDescription = "群成员与设置",
                        badgeDot = requests.isNotEmpty(),
                        badgeDotColor = colors.destructive,
                        size = 34.dp,
                        iconSize = 16.dp,
                        onClick = {
                            haptics.tick()
                            inspectorTab = if (requests.isNotEmpty()) AndroidInspectorTab.Members else AndroidInspectorTab.Agents
                            inspectorOpen = true
                        },
                    )
                }
            },
        )

        // Subtle Group Announcement Banner
        if (displayGroupDesc.isNotBlank() && !announcementDismissed) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.muted.copy(alpha = 0.45f))
                    .padding(horizontal = 14.dp, vertical = 7.dp),
            ) {
                Text(
                    text = "群公告",
                    color = colors.brandBright,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.brand.copy(alpha = 0.14f))
                        .padding(horizontal = 6.dp, vertical = 2.dp),
                )
                Text(
                    text = displayGroupDesc,
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_x),
                    contentDescription = "收起群公告",
                    tint = colors.mutedForeground,
                    modifier = Modifier
                        .size(22.dp)
                        .clip(CircleShape)
                        .clickable { announcementDismissed = true }
                        .padding(4.dp),
                )
            }
        }

        // Inline Local Message Search Bar
        if (searchOpen) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.card)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.7f))
                        .padding(horizontal = 10.dp, vertical = 7.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_search),
                        contentDescription = null,
                        tint = colors.mutedForeground,
                        modifier = Modifier.size(14.dp),
                    )
                    Box(modifier = Modifier.weight(1f)) {
                        if (searchQuery.isEmpty()) {
                            Text("搜索已加载消息或发送人…", color = colors.mutedForeground, fontSize = 13.sp)
                        }
                        BasicTextField(
                            value = searchQuery,
                            onValueChange = { searchQuery = it },
                            singleLine = true,
                            textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                            cursorBrush = SolidColor(colors.brandBright),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                    if (searchQuery.isNotBlank()) {
                        Text(
                            text = "${searchHits.size} 条",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                        )
                    }
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_x),
                        contentDescription = "关闭搜索",
                        tint = colors.mutedForeground,
                        modifier = Modifier
                            .size(20.dp)
                            .clickable {
                                searchOpen = false
                                searchQuery = ""
                            }
                            .padding(2.dp),
                    )
                }
                if (searchQuery.isNotBlank()) {
                    if (searchHits.isEmpty()) {
                        Text(
                            text = "在当前已加载的 ${events.size} 条消息中未找到匹配内容",
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                            modifier = Modifier.padding(top = 6.dp, start = 4.dp),
                        )
                    } else {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .padding(top = 6.dp)
                                .heightIn(max = 180.dp)
                                .verticalScroll(rememberScrollState()),
                        ) {
                            searchHits.take(20).forEach { hit ->
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.muted.copy(alpha = 0.45f))
                                        .clickable {
                                            searchOpen = false
                                            jumpToSeq(hit.seq)
                                        }
                                        .padding(horizontal = 10.dp, vertical = 7.dp),
                                ) {
                                    Text(
                                        text = hit.senderDisplayName(),
                                        color = colors.brandBright,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                        maxLines = 1,
                                    )
                                    Text(
                                        text = singleLineGroupExcerpt(hit.body, 56),
                                        color = colors.foreground,
                                        fontSize = 12.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        if (activeVoiceRoom != null || (voiceSheetOpen && voiceMinimized)) {
            val room = activeVoiceRoom
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.brand.copy(alpha = 0.12f))
                    .bouncyClickable(pressedScale = 0.99f) {
                        haptics.tick()
                        voiceMinimized = false
                        voiceSheetOpen = true
                    }
                    .padding(horizontal = 14.dp, vertical = 9.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.weight(1f),
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(colors.statusOnline),
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = if (room != null) {
                            "${room.joinedCount.coerceAtLeast(1)} 人正在语音通话${if (room.e2eeEnabled) "（P2P 加密）" else "（P2P）"}"
                        } else {
                            "群语音通话进行中"
                        },
                        color = colors.brandBright,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    text = if (room?.selfJoined == true || voiceSheetOpen) "返回通话" else "点击加入",
                    color = colors.onBrand,
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.brand)
                        .padding(horizontal = 11.dp, vertical = 4.dp),
                )
            }
        }

        if (error.isNotBlank()) {
            Text(
                text = error,
                color = colors.destructive,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.destructive.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            )
        }

        // Message Stream + Floating Scroll-to-Bottom Pill
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
            LazyColumn(
                state = listState,
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 14.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier.fillMaxSize(),
            ) {
                if (loading && events.isEmpty()) {
                    item(key = "loading") {
                        ShimmerSkeletonRows(count = 4, chatMode = true)
                    }
                }
                if (!loading && events.isEmpty()) {
                    item(key = "empty") {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 32.dp),
                        ) {
                            GroupAvatar(
                                members = headerAvatarMembers,
                                fallbackName = displayGroupName,
                                fallbackSeed = group.id,
                                size = 50.dp,
                            )
                            Text(
                                text = "「$displayGroupName」已准备就绪",
                                color = colors.foreground,
                                fontSize = 15.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = if (group.isLocalOnly) {
                                    "本机多智能体群聊已就绪。点右上角可拉入本机智能体，随时 @ 协作问答。"
                                } else {
                                    "所有消息端到端加密。点右上角可拉入本机智能体，随时 @ 协作问答。"
                                },
                                color = colors.mutedForeground,
                                fontSize = 12.5.sp,
                                lineHeight = 18.sp,
                            )
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.padding(top = 6.dp),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(colors.brand)
                                        .bouncyClickable(pressedScale = 0.95f) {
                                            haptics.tick()
                                            inspectorTab = AndroidInspectorTab.Agents
                                            inspectorOpen = true
                                        }
                                        .padding(horizontal = 13.dp, vertical = 7.dp),
                                ) {
                                    Text("添加智能体", color = colors.onBrand, fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
                                }
                                if (!group.isLocalOnly && !group.isAccountMeshAll) {
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(10.dp))
                                            .background(colors.card)
                                            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                            .bouncyClickable(pressedScale = 0.95f) {
                                                haptics.tick()
                                                scope.launch {
                                                    GroupChatApi.getInvite(group.id).onSuccess { inviteDialog = it }
                                                }
                                            }
                                            .padding(horizontal = 13.dp, vertical = 7.dp),
                                    ) {
                                        Text("邀请二维码", color = colors.foreground, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                                    }
                                }
                            }
                        }
                    }
                }

                if (page?.hasMore == true && events.isNotEmpty()) {
                    item(key = "load-older") {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(bottom = 10.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(colors.card)
                                    .border(1.dp, colors.border, RoundedCornerShape(999.dp))
                                    .bouncyClickable(pressedScale = 0.96f, onClick = ::loadOlderEvents)
                                    .padding(horizontal = 12.dp, vertical = 6.dp),
                            ) {
                                if (loadingOlder) {
                                    CircularProgressIndicator(
                                        strokeWidth = 1.8.dp,
                                        color = colors.brandBright,
                                        modifier = Modifier.size(12.dp),
                                    )
                                }
                                Text(
                                    text = if (loadingOlder) "正在加载更早消息…" else "加载更早消息",
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        }
                    }
                }

                val firstUnreadSeq = initialReadSeq?.takeIf { it > 0L }?.let { r ->
                    events.firstOrNull { it.seq > r }?.seq
                }

                itemsIndexed(events, key = { _, item -> item.seq }) { index, ev ->
                    val prev = if (index > 0) events[index - 1] else null
                    val curTs = parseIsoMillis(ev.createdAt)
                    val prevTs = prev?.let { parseIsoMillis(it.createdAt) } ?: 0L
                    val showTimeDivider = prev == null || (curTs > 0L && prevTs > 0L && curTs - prevTs > 5 * 60 * 1000L)
                    val showUnreadDivider = firstUnreadSeq != null && ev.seq == firstUnreadSeq

                    Column(modifier = Modifier.fillMaxWidth()) {
                        if (showUnreadDivider) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 10.dp),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .weight(1f)
                                        .height(1.dp)
                                        .background(colors.brand.copy(alpha = 0.35f)),
                                )
                                Text(
                                    text = "以下为新消息",
                                    color = colors.brandBright,
                                    fontSize = 10.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(999.dp))
                                        .background(colors.brand.copy(alpha = 0.13f))
                                        .padding(horizontal = 9.dp, vertical = 2.dp),
                                )
                                Box(
                                    modifier = Modifier
                                        .weight(1f)
                                        .height(1.dp)
                                        .background(colors.brand.copy(alpha = 0.35f)),
                                )
                            }
                        }
                        if (showTimeDivider) {
                            val label = formatGroupDividerTime(ev.createdAt)
                            if (label.isNotBlank()) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(top = if (index == 0) 2.dp else 14.dp, bottom = 10.dp),
                                ) {
                                    Text(
                                        text = label,
                                        color = colors.mutedForeground.copy(alpha = 0.72f),
                                        fontSize = 11.sp,
                                    )
                                }
                            }
                        }

                        if (ev.kind != "message") {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 4.dp),
                            ) {
                                Text(
                                    text = if (ev.kind == "voice.call.record") {
                                        "📞 ${ev.body.ifBlank { "语音通话" }}"
                                    } else {
                                        ev.body.ifBlank { "${ev.senderName} · ${ev.kind}" }
                                    },
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(999.dp))
                                        .background(colors.muted.copy(alpha = 0.7f))
                                        .padding(horizontal = 10.dp, vertical = 3.dp),
                                )
                            }
                        } else {
                            val isAgent = ev.senderType == "agent"
                            val mine = !isAgent && selfNodeId.isNotBlank() && ev.senderNodeId == selfNodeId
                            val groupedWithPrev = !showTimeDivider &&
                                ev.replyToSeq == null &&
                                prev != null &&
                                prev.kind == "message" &&
                                prev.senderIdentityKey() == ev.senderIdentityKey() &&
                                (curTs - prevTs <= 3 * 60 * 1000L)
                            val quotedEvent = ev.replyToSeq?.let { eventsBySeq[it] }
                            val isHighlighted = highlightedSeq == ev.seq
                            val isFailedAgent = isAgent && ev.turnStatus == "failed"
                            val isFailedResolved = isFailedAgent &&
                                ev.senderAgentId.isNotBlank() &&
                                ev.replyToSeq != null &&
                                "${ev.senderAgentId}:${ev.replyToSeq}" in resolvedReplyKeys
                            val unmatchedFailedTurns = if (!isAgent) {
                                failedTurnsBySeq[ev.seq].orEmpty()
                            } else {
                                emptyList()
                            }
                            val topGap = if (groupedWithPrev) 2.dp else if (showTimeDivider) 0.dp else 10.dp

                            GroupMessageRowAndroid(
                                groupId = group.id,
                                ev = ev,
                                mine = mine,
                                isAgent = isAgent,
                                groupedWithPrev = groupedWithPrev,
                                quotedEvent = quotedEvent,
                                highlighted = isHighlighted,
                                isFailedAgent = isFailedAgent,
                                isFailedResolved = isFailedResolved,
                                failedTurnsForSeq = unmatchedFailedTurns,
                                retryingKey = retryingKey,
                                onRetry = { targetSeq, targetAgentId ->
                                    triggerRetry(targetSeq, targetAgentId)
                                },
                                onJumpToSeq = ::jumpToSeq,
                                onQuote = { quoteEvent(ev) },
                                onMention = { mentionSender(ev) },
                                onCopy = { copyText(ev.body) },
                                onPreviewImage = ::openImagePreview,
                                onReuseFile = ::attachSpaceFile,
                                onDownloadFile = ::downloadAndSaveFile,
                                onLongPress = {
                                    haptics.longPress()
                                    actionTarget = ev
                                },
                                modifier = Modifier.padding(top = topGap),
                            )
                        }
                    }
                }

                // In-stream animated typing agent cards
                activeTypingAgents.entries.forEach { (tKey, item) ->
                    item(key = "typing-$tKey") {
                        val countHeadline = formatLiveToolHeadline(
                            searchCount = item.searchCount,
                            toolCount = item.toolCount,
                            compact = true,
                            suffix = if (item.isRemote) item.hostName else "",
                        )
                        val statusText = countHeadline.ifBlank {
                            when {
                                item.isRemote && item.hostName.isNotBlank() -> "正在思考 · ${item.hostName}…"
                                item.isRemote -> "远程节点正在思考…"
                                else -> "正在思考…"
                            }
                        }
                        val preview = item.toolPreview.ifBlank { item.activeTool }
                        GroupAgentTypingRowAndroid(
                            agentName = item.agentName,
                            statusText = statusText,
                            toolPreview = preview,
                            startedAtMs = item.startedAtMs,
                            onStop = if (item.isRemote) {
                                null
                            } else {
                                {
                                    haptics.tick()
                                    typingAgents = typingAgents - tKey
                                    scope.launch {
                                        GroupChatApi.stopAgent(group.id, item.agentId).onFailure {
                                            Toast.makeText(context, it.message ?: "停止失败", Toast.LENGTH_SHORT).show()
                                        }
                                        reloadSeq += 1
                                    }
                                }
                            },
                            modifier = Modifier.padding(top = 10.dp),
                        )
                    }
                }

                // Active background child window task cards
                backgroundTasks.forEach { task ->
                    item(key = "bgtask-${task.sessionId}") {
                        GroupBackgroundTaskRowAndroid(
                            task = task,
                            onStop = {
                                haptics.tick()
                                scope.launch {
                                    GroupChatApi.stopAgent(group.id, task.agentId, task.sessionId).onFailure {
                                        Toast.makeText(context, it.message ?: "停止子窗口失败", Toast.LENGTH_SHORT).show()
                                    }
                                    reloadSeq += 1
                                }
                            },
                            modifier = Modifier.padding(top = 8.dp),
                        )
                    }
                }
            }

            // Floating Scroll-to-Bottom / Unseen Pill
            if (!isNearBottom && events.isNotEmpty()) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .padding(bottom = 10.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.popover)
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(999.dp))
                        .bouncyClickable(pressedScale = 0.95f) {
                            haptics.tick()
                            unseenCount = 0
                            scope.launch {
                                val headerOffset = if (page?.hasMore == true) 1 else 0
                                val target = (headerOffset + events.size + activeTypingAgents.size + backgroundTasks.size - 1).coerceAtLeast(0)
                                runCatching { listState.animateScrollToItem(target) }
                            }
                        }
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_arrow_down),
                        contentDescription = null,
                        tint = colors.foreground,
                        modifier = Modifier.size(13.dp),
                    )
                    Text(
                        text = if (unseenCount > 0) "$unseenCount 条新消息" else "回到底部",
                        color = colors.foreground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }

        // Inline @ Autocomplete Floating Panel
        if (mentionMenuOpen) {
            val agentChoices = filteredCandidates.filter { it.isAgent }
            val peerChoices = filteredCandidates.filter { !it.isAgent }
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 4.dp)
                    .heightIn(max = 220.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(colors.popover)
                    .border(1.dp, colors.borderAccent, RoundedCornerShape(16.dp))
                    .verticalScroll(rememberScrollState())
                    .padding(8.dp),
            ) {
                if (filteredCandidates.isEmpty()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 6.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = if (inlineMention?.query?.isNotBlank() == true) {
                                "未找到「${inlineMention.query}」"
                            } else {
                                "暂无可 @ 的智能体或成员"
                            },
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                        Text(
                            text = "+ 添加智能体",
                            color = colors.brandBright,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .clickable {
                                    inspectorTab = AndroidInspectorTab.Agents
                                    inspectorOpen = true
                                }
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                    }
                } else {
                    if (agentChoices.isNotEmpty()) {
                        Text(
                            text = "群内智能体（@ 后自动回复）",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                        agentChoices.forEach { target ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .clickable { pickMention(target, replaceInline = inlineMention != null) }
                                    .padding(horizontal = 8.dp, vertical = 7.dp),
                            ) {
                                Face(
                                    name = target.label,
                                    seed = target.agentId?.ifBlank { null } ?: target.nodeId,
                                    size = 28.dp,
                                    fontSize = 11.sp,
                                )
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        text = target.label,
                                        color = colors.foreground,
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        text = "主机：${target.hostName}",
                                        color = colors.mutedForeground,
                                        fontSize = 10.5.sp,
                                        maxLines = 1,
                                    )
                                }
                                Box(
                                    modifier = Modifier
                                        .size(7.dp)
                                        .clip(CircleShape)
                                        .background(if (target.online) colors.statusOnline else colors.mutedForeground.copy(alpha = 0.4f)),
                                )
                            }
                        }
                    }
                    if (peerChoices.isNotEmpty()) {
                        Text(
                            text = "群成员",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                        peerChoices.forEach { target ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .clickable { pickMention(target, replaceInline = inlineMention != null) }
                                    .padding(horizontal = 8.dp, vertical = 6.dp),
                            ) {
                                val tint = senderTintColor(target.nodeId)
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .size(26.dp)
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(tint.copy(alpha = 0.15f)),
                                ) {
                                    Text(
                                        text = target.label.take(1).uppercase(),
                                        color = tint,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                }
                                Text(
                                    text = target.label,
                                    color = colors.foreground,
                                    fontSize = 13.sp,
                                    modifier = Modifier.weight(1f),
                                )
                                Text(
                                    text = if (target.online) "在线" else "离线",
                                    color = if (target.online) colors.statusOnline else colors.mutedForeground,
                                    fontSize = 10.5.sp,
                                )
                            }
                        }
                    }
                }
            }
        }

        // Quick 1-click @Agent strip above composer
        if (groupAgents.isNotEmpty() && !mentionMenuOpen) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.chat)
                    .horizontalScroll(rememberScrollState())
                    .padding(start = 14.dp, end = 14.dp, top = 4.dp, bottom = 2.dp),
            ) {
                Text(
                    text = "快捷 @",
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                )
                allCandidates.filter { it.isAgent }.take(8).forEach { cand ->
                    val isSelected = selectedMentions.any { it.key == cand.key }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(
                                if (isSelected) colors.brand.copy(alpha = 0.14f) else colors.card,
                            )
                            .border(
                                width = 1.dp,
                                color = if (isSelected) colors.brand.copy(alpha = 0.45f) else colors.border,
                                shape = RoundedCornerShape(999.dp),
                            )
                            .bouncyClickable(pressedScale = 0.95f) {
                                haptics.tick()
                                pickMention(cand, replaceInline = false)
                            }
                            .padding(horizontal = 9.dp, vertical = 4.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(if (cand.online) colors.statusOnline else colors.mutedForeground.copy(alpha = 0.4f)),
                        )
                        Text(
                            text = cand.label,
                            color = if (isSelected) colors.brandBright else colors.foreground,
                            fontSize = 11.5.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.widthIn(max = 96.dp),
                        )
                    }
                }
            }
        }

        // Sleek Capsule Composer (matching Astmora Android 1v1)
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(colors.chat)
                .then(if (!imeVisible) Modifier.navigationBarsPadding() else Modifier)
                .padding(horizontal = 12.dp, vertical = 8.dp),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(22.dp))
                    .background(colors.card)
                    .border(1.dp, colors.borderAccent.copy(alpha = 0.85f), RoundedCornerShape(22.dp)),
            ) {
                // Quote Banner inside Composer
                replyTo?.let { rt ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(colors.muted.copy(alpha = 0.45f))
                            .padding(horizontal = 12.dp, vertical = 7.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_corner_up_left),
                            contentDescription = null,
                            tint = colors.brandBright,
                            modifier = Modifier.size(13.dp),
                        )
                        Text(
                            text = "回复 ${rt.senderLabel}：${rt.excerpt}",
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = "×",
                            color = colors.mutedForeground,
                            fontSize = 15.sp,
                            modifier = Modifier
                                .clickable { replyTo = null }
                                .padding(horizontal = 4.dp),
                        )
                    }
                }

                // Selected Mentions Strip inside Composer
                if (selectedMentions.isNotEmpty()) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState())
                            .padding(start = 12.dp, end = 12.dp, top = 7.dp, bottom = 2.dp),
                    ) {
                        selectedMentions.forEach { m ->
                            Text(
                                text = "@${m.label}${if (m.hostName.isNotBlank()) "·${m.hostName}" else ""} ×",
                                color = if (m.isAgent) colors.brandBright else colors.foreground,
                                fontSize = 11.sp,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(if (m.isAgent) colors.brand.copy(alpha = 0.14f) else colors.muted)
                                    .clickable {
                                        selectedMentions = selectedMentions.filterNot { it.key == m.key }
                                    }
                                    .padding(horizontal = 8.dp, vertical = 3.dp),
                            )
                        }
                    }
                }

                // Pending Attachments Strip inside Composer
                if (pendingAttachments.isNotEmpty()) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState())
                            .padding(start = 12.dp, end = 12.dp, top = 7.dp, bottom = 2.dp),
                    ) {
                        pendingAttachments.forEach { att ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(5.dp),
                                modifier = Modifier
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.muted.copy(alpha = 0.75f))
                                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                    .padding(horizontal = 8.dp, vertical = 4.dp),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_file_text),
                                    contentDescription = null,
                                    tint = colors.mutedForeground,
                                    modifier = Modifier.size(12.dp),
                                )
                                Text(
                                    text = "${att.name} · ${formatGroupFileSize(att.sizeBytes)}${if (att.spaceFile != null) " · 复用" else ""}",
                                    color = colors.foreground,
                                    fontSize = 11.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.widthIn(max = 180.dp),
                                )
                                Text(
                                    text = "×",
                                    color = colors.mutedForeground,
                                    fontSize = 13.sp,
                                    modifier = Modifier
                                        .clickable {
                                            pendingAttachments = pendingAttachments.filterNot { it.key == att.key }
                                        }
                                        .padding(horizontal = 2.dp),
                                )
                            }
                        }
                    }
                }

                Row(
                    verticalAlignment = Alignment.Bottom,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 8.dp, end = 8.dp, top = 7.dp, bottom = 7.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(CircleShape)
                            .bouncyClickable(pressedScale = 0.90f) {
                                if (!sending) {
                                    haptics.tick()
                                    composeFilePicker.launch(arrayOf("*/*"))
                                }
                            },
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_paperclip),
                            contentDescription = "添加群文件或图片",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(17.dp),
                        )
                    }
                    if (allCandidates.isNotEmpty()) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(30.dp)
                                .clip(CircleShape)
                                .bouncyClickable(pressedScale = 0.90f) {
                                    if (!sending) {
                                        haptics.tick()
                                        draft = if (draft.isEmpty() || draft.endsWith(" ") || draft.endsWith("\n")) {
                                            "$draft@"
                                        } else {
                                            "$draft @"
                                        }
                                    }
                                },
                        ) {
                            Text(
                                text = "@",
                                color = colors.mutedForeground,
                                fontSize = 15.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                    Box(
                        contentAlignment = Alignment.CenterStart,
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 34.dp, max = 120.dp)
                            .verticalScroll(rememberScrollState())
                            .padding(vertical = 6.dp),
                    ) {
                        if (draft.isEmpty()) {
                            Text(
                                text = if (pendingAttachments.isNotEmpty()) {
                                    "输入 @智能体 即可直接传给智能体分析"
                                } else if (groupAgents.isNotEmpty()) {
                                    "给「$displayGroupName」发消息，输入 @ 提及智能体"
                                } else {
                                    "给「$displayGroupName」发消息"
                                },
                                color = colors.mutedForeground,
                                fontSize = 14.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        BasicTextField(
                            value = draft,
                            onValueChange = { next ->
                                draft = next
                                selectedMentions = selectedMentions.filter { m ->
                                    next.contains("@${m.label}") ||
                                        (replyTo?.isAgent == true && replyTo?.nodeId == m.nodeId && replyTo?.agentId == m.agentId)
                                }
                            },
                            textStyle = TextStyle(color = colors.foreground, fontSize = 15.sp, lineHeight = 21.sp),
                            cursorBrush = SolidColor(colors.brandBright),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }

                    val canSend = (draft.isNotBlank() || pendingAttachments.isNotEmpty()) && !sending
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(CircleShape)
                            .background(if (canSend) colors.brand else colors.muted)
                            .bouncyClickable(pressedScale = 0.90f) {
                                if (!canSend) return@bouncyClickable
                                val text = draft.trim()
                                val mentionList = selectedMentions
                                val quoteSeq = replyTo?.seq
                                val attachments = pendingAttachments
                                haptics.tick()
                                sending = true
                                scope.launch {
                                    val uploadedIds = mutableListOf<String>()
                                    var uploadFailedMsg: String? = null
                                    for (att in attachments) {
                                        if (att.spaceFile != null) {
                                            uploadedIds.add(att.spaceFile.id)
                                        } else if (att.localBytes != null) {
                                            val up = GroupChatApi.uploadFile(
                                                groupId = group.id,
                                                fileName = att.name,
                                                mimeType = att.mimeType,
                                                bytes = att.localBytes,
                                            )
                                            up.fold(
                                                onSuccess = { uploadedIds.add(it.id) },
                                                onFailure = { uploadFailedMsg = it.message ?: "上传文件失败" },
                                            )
                                            if (uploadFailedMsg != null) break
                                        }
                                    }
                                    if (uploadFailedMsg != null) {
                                        Toast.makeText(context, uploadFailedMsg, Toast.LENGTH_SHORT).show()
                                        sending = false
                                        return@launch
                                    }
                                    val finalBody = text.ifBlank {
                                        if (uploadedIds.size == 1) "发送了 1 个文件" else "发送了 ${uploadedIds.size} 个文件"
                                    }
                                    GroupChatApi.sendMessage(
                                        groupId = group.id,
                                        text = finalBody,
                                        mentions = mentionList,
                                        replyToSeq = quoteSeq,
                                        fileIds = uploadedIds,
                                    ).fold(
                                        onSuccess = {
                                            draft = ""
                                            selectedMentions = emptyList()
                                            pendingAttachments = emptyList()
                                            replyTo = null
                                            reloadSeq += 1
                                            onGroupsChanged()
                                        },
                                        onFailure = {
                                            Toast.makeText(context, it.message ?: "发送失败", Toast.LENGTH_SHORT).show()
                                        },
                                    )
                                    sending = false
                                }
                            },
                    ) {
                        if (sending) {
                            CircularProgressIndicator(
                                strokeWidth = 2.dp,
                                color = colors.mutedForeground,
                                modifier = Modifier.size(15.dp),
                            )
                        } else {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_arrow_up),
                                contentDescription = "发送",
                                tint = if (canSend) colors.onBrand else colors.mutedForeground,
                                modifier = Modifier.size(16.dp),
                            )
                        }
                    }
                }
            }
        }
    }

    // Long-press Message Action Sheet
    actionTarget?.let { targetEv ->
        val isFailedNotice = targetEv.senderType == "agent" && targetEv.turnStatus == "failed"
        val hasLocalMention = targetEv.senderType != "agent" &&
            selfNodeId.isNotBlank() &&
            targetEv.mentions.any { it.nodeId == selfNodeId && it.agentId.isNotBlank() }
        val canRetry = isFailedNotice || hasLocalMention
        GroupMessageActionDialog(
            ev = targetEv,
            canMention = targetEv.senderType == "agent" || targetEv.senderNodeId != selfNodeId,
            canRetry = canRetry,
            onDismiss = { actionTarget = null },
            onRetry = {
                actionTarget = null
                if (isFailedNotice) {
                    triggerRetry(
                        targetEv.replyToSeq ?: targetEv.seq,
                        targetEv.senderAgentId.ifBlank { null },
                    )
                } else {
                    triggerRetry(targetEv.seq, null)
                }
            },
            onQuote = {
                actionTarget = null
                quoteEvent(targetEv)
            },
            onMention = {
                actionTarget = null
                mentionSender(targetEv)
            },
            onCopy = {
                actionTarget = null
                copyText(targetEv.body)
                Toast.makeText(context, "已复制消息内容", Toast.LENGTH_SHORT).show()
            },
        )
    }

    if (voicePickerOpen) {
        GroupVoiceMemberPickerDialog(
            groupId = group.id,
            groupName = group.name,
            selfNodeId = page?.selfNodeId.orEmpty(),
            title = "发起群语音通话",
            confirmLabel = "开始通话",
            allowEmptyConfirm = true,
            onDismiss = { voicePickerOpen = false },
            onConfirm = { accountIds, nodeIds ->
                voicePickerOpen = false
                scope.launch {
                    GroupVoiceApi.startCall(group.id, accountIds, nodeIds).fold(
                        onSuccess = {
                            activeVoiceRoom = it
                            voiceSheetOpen = true
                        },
                        onFailure = { err ->
                            Toast.makeText(context, err.message ?: "发起群语音失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                }
            },
        )
    }

    if (voiceSheetOpen) {
        GroupVoiceCallSheet(
            groupId = group.id,
            groupName = displayGroupName,
            selfNodeId = page?.selfNodeId.orEmpty(),
            minimized = voiceMinimized,
            onMinimize = { voiceMinimized = true },
            onDismiss = {
                voiceSheetOpen = false
                voiceMinimized = false
                reloadSeq += 1
            },
        )
    }

    // Invite QR Dialog
    inviteDialog?.let { inv ->
        val qrBitmap = remember(inv.inviteUri) { generateQrBitmap(inv.inviteUri, sizePx = 560) }
        AlertDialog(
            containerColor = colors.popover,
            onDismissRequest = { inviteDialog = null },
            title = { Text("邀请加入「${inv.groupName.ifBlank { group.name }}」", fontSize = 16.sp) },
            text = {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = if (inv.hasKey) "用另一台手机扫码即可导入端到端群密钥并申请入群：" else "扫码或粘贴邀请链接：",
                        fontSize = 12.5.sp,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (qrBitmap != null) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(204.dp)
                                .clip(RoundedCornerShape(14.dp))
                                .background(Color.White)
                                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                .padding(8.dp),
                        ) {
                            Image(
                                bitmap = qrBitmap,
                                contentDescription = "群聊邀请二维码",
                                modifier = Modifier.fillMaxSize(),
                            )
                        }
                    }
                    Text(
                        text = inv.inviteUri,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 10.5.sp,
                        maxLines = 4,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.muted)
                            .padding(8.dp),
                    )
                }
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        copyGroupClipboard(context, "群聊邀请链接", inv.inviteUri)
                        inviteDialog = null
                    },
                ) { Text("复制链接") }
            },
            dismissButton = {
                TextButton(onClick = { inviteDialog = null }) { Text("关闭") }
            },
        )
    }

    // Universal Studio File Preview Dialog (Image / Excel / CSV / Word / PPT / Markdown / Code / Archive)
    previewImageFile?.let { file ->
        GroupFilePreviewDialogAndroid(
            file = file,
            loading = previewFileLoading,
            error = previewFileError,
            bitmap = previewImageBitmap,
            preview = previewFileData,
            onDismiss = {
                previewImageFile = null
                previewImageBitmap = null
                previewFileData = null
                previewFileError = ""
            },
            onReuse = {
                attachSpaceFile(file)
                previewImageFile = null
                previewImageBitmap = null
                previewFileData = null
            },
            onDownload = { downloadAndSaveFile(file) },
        )
    }

    // Native Bottom Sheet for Group Files / Agents / Members / Settings
    if (inspectorOpen) {
        GroupInspectorBottomSheet(
            group = group,
            tab = inspectorTab,
            onTabChange = { inspectorTab = it },
            selfNodeId = selfNodeId,
            selfDeviceName = selfDeviceName,
            hasKey = hasKey,
            filesPage = groupFilesPage,
            uploadingFile = uploadingSpaceFile,
            groupAgents = groupAgents,
            localAgents = localAgents,
            members = members,
            requests = requests,
            onDismiss = { inspectorOpen = false },
            onUploadSpaceFile = { spaceFilePicker.launch(arrayOf("*/*")) },
            onReuseSpaceFile = { f ->
                inspectorOpen = false
                attachSpaceFile(f)
            },
            onPreviewSpaceFile = { f ->
                inspectorOpen = false
                openImagePreview(f)
            },
            onDownloadSpaceFile = ::downloadAndSaveFile,
            onDeleteSpaceFile = { f ->
                scope.launch {
                    GroupChatApi.deleteFile(group.id, f.id).fold(
                        onSuccess = {
                            Toast.makeText(context, "已删除 ${f.fileName}", Toast.LENGTH_SHORT).show()
                            reloadSeq += 1
                        },
                        onFailure = {
                            Toast.makeText(context, it.message ?: "删除失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                }
            },
            onAskAgent = { ga ->
                inspectorOpen = false
                pickMention(
                    GroupMentionTarget(
                        key = "agent:${ga.nodeId}:${ga.agentId}",
                        label = ga.displayName,
                        hostName = ga.deviceName.ifBlank { shortGroupNode(ga.nodeId) },
                        role = ga.role,
                        nodeId = ga.nodeId,
                        agentId = ga.agentId,
                        isAgent = true,
                        online = ga.online,
                    ),
                    replaceInline = false,
                )
            },
            onAddLocalAgent = { la ->
                scope.launch {
                    GroupChatApi.addAgent(
                        groupId = group.id,
                        agentId = la.id,
                        agentName = la.name.ifBlank { la.id },
                        role = la.role,
                    ).onFailure {
                        Toast.makeText(context, it.message ?: "添加失败", Toast.LENGTH_SHORT).show()
                    }
                    reloadSeq += 1
                }
            },
            onRemoveAgent = { ga ->
                scope.launch {
                    GroupChatApi.removeAgent(group.id, ga.nodeId, ga.agentId)
                    reloadSeq += 1
                }
            },
            onReviewRequest = { reqId, approve ->
                scope.launch {
                    GroupChatApi.reviewJoinRequest(group.id, reqId, approve)
                    reloadSeq += 1
                    onGroupsChanged()
                }
            },
            onOpenInvite = {
                inspectorOpen = false
                scope.launch {
                    GroupChatApi.getInvite(group.id).fold(
                        onSuccess = { inviteDialog = it },
                        onFailure = { Toast.makeText(context, it.message ?: "生成邀请失败", Toast.LENGTH_SHORT).show() },
                    )
                }
            },
            onCopyGroupId = { copyGroupClipboard(context, "群 ID", group.id) },
            onGroupUpdated = { newName, newDesc ->
                if (!newName.isNullOrBlank()) displayGroupName = newName
                if (newDesc != null) displayGroupDesc = newDesc
                reloadSeq += 1
                onGroupsChanged()
            },
            onGroupRemoved = {
                inspectorOpen = false
                onBack()
            },
        )
    }
}

@Composable
private fun GroupMessageFilesAndroid(
    groupId: String,
    files: List<GroupFileItem>,
    onPreviewImage: (GroupFileItem) -> Unit,
    onReuseFile: (GroupFileItem) -> Unit,
    onDownloadFile: (GroupFileItem) -> Unit,
) {
    if (files.isEmpty()) return
    val colors = LocalWorkbenchColors.current
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.padding(top = 8.dp),
    ) {
        files.forEach { f ->
            if (f.isImage && !f.locked) {
                val cacheKey = "$groupId:${f.id}"
                var bmp by remember(cacheKey) { mutableStateOf(GroupImageCache.get(cacheKey)) }
                var loadFailed by remember(cacheKey) { mutableStateOf(false) }
                var retryTick by remember(cacheKey) { mutableIntStateOf(0) }
                LaunchedEffect(cacheKey, retryTick) {
                    if (bmp == null) {
                        loadFailed = false
                        GroupChatApi.downloadFileBytes(groupId, f.id).fold(
                            onSuccess = { bytes ->
                                val decoded = withContext(Dispatchers.Default) {
                                    decodeScaledGroupBitmap(bytes, maxDim = 1280)
                                }
                                if (decoded != null) {
                                    GroupImageCache.put(cacheKey, decoded)
                                    bmp = decoded
                                } else {
                                    loadFailed = true
                                }
                            },
                            onFailure = {
                                loadFailed = true
                            },
                        )
                    }
                }
                Column(
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.45f))
                        .border(1.dp, colors.border.copy(alpha = 0.7f), RoundedCornerShape(10.dp))
                        .clickable {
                            if (loadFailed) retryTick += 1 else onPreviewImage(f)
                        },
                ) {
                    if (bmp != null) {
                        Image(
                            bitmap = bmp!!.asImageBitmap(),
                            contentDescription = f.fileName,
                            contentScale = ContentScale.Crop,
                            modifier = Modifier
                                .widthIn(max = 240.dp)
                                .heightIn(min = 90.dp, max = 200.dp),
                        )
                    } else {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .width(180.dp)
                                .height(100.dp),
                        ) {
                            Text(
                                text = if (loadFailed) "图片加载失败 · 点击重试" else "解密加载图片…",
                                color = if (loadFailed) colors.destructive else colors.mutedForeground,
                                fontSize = 11.sp,
                            )
                        }
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier
                            .widthIn(min = 160.dp, max = 240.dp)
                            .padding(horizontal = 8.dp, vertical = 5.dp),
                    ) {
                        Text(
                            text = f.fileName,
                            color = colors.foreground,
                            fontSize = 11.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = "引用",
                            color = colors.brandBright,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clickable { onReuseFile(f) }
                                .padding(start = 8.dp),
                        )
                    }
                }
            } else {
                val (badgeLabel, badgeTint) = groupFileBadgeInfo(f.fileName, f.mimeType)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.background.copy(alpha = 0.85f))
                        .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                        .clickable { onPreviewImage(f) }
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(RoundedCornerShape(9.dp))
                            .background(badgeTint.copy(alpha = 0.14f))
                            .border(1.dp, badgeTint.copy(alpha = 0.25f), RoundedCornerShape(9.dp)),
                    ) {
                        Text(
                            text = badgeLabel,
                            color = badgeTint,
                            fontSize = 9.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = f.fileName,
                            color = colors.foreground,
                            fontSize = 12.5.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = "${formatGroupFileSize(f.sizeBytes)}${if (f.encrypted) " · E2EE" else ""} · 点击预览",
                            color = colors.mutedForeground,
                            fontSize = 10.5.sp,
                        )
                    }
                    Text(
                        text = "引用",
                        color = colors.brandBright,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(7.dp))
                            .background(colors.brand.copy(alpha = 0.12f))
                            .clickable { onReuseFile(f) }
                            .padding(horizontal = 7.dp, vertical = 4.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun GroupFilePreviewDialogAndroid(
    file: GroupFileItem,
    loading: Boolean,
    error: String,
    bitmap: Bitmap?,
    preview: GroupFilePreviewData?,
    onDismiss: () -> Unit,
    onReuse: () -> Unit,
    onDownload: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val (badgeLabel, badgeTint) = groupFileBadgeInfo(file.fileName, file.mimeType)
    var activeSheetIdx by remember(file.id) { mutableIntStateOf(0) }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth(0.95f)
                .heightIn(min = 260.dp, max = 640.dp)
                .clip(RoundedCornerShape(20.dp))
                .background(colors.popover)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(20.dp))
                .padding(14.dp),
        ) {
            // Header
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(RoundedCornerShape(9.dp))
                        .background(badgeTint.copy(alpha = 0.15f)),
                ) {
                    Text(
                        text = badgeLabel,
                        color = badgeTint,
                        fontSize = 9.5.sp,
                        fontWeight = FontWeight.Bold,
                    )
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = file.fileName,
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = "${formatGroupFileSize(file.sizeBytes)}${if (file.uploaderName.isNotBlank()) " · ${file.uploaderName}" else ""}${if (file.encrypted) " · E2EE" else ""}",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                    )
                }
                Text(
                    text = "×",
                    color = colors.mutedForeground,
                    fontSize = 20.sp,
                    modifier = Modifier
                        .clickable(onClick = onDismiss)
                        .padding(horizontal = 6.dp),
                )
            }

            Spacer(modifier = Modifier.height(10.dp))

            // Body
            Box(
                modifier = Modifier
                    .weight(1f, fill = false)
                    .fillMaxWidth()
                    .heightIn(min = 180.dp, max = 460.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.background)
                    .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
            ) {
                when {
                    loading -> {
                        Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                            Text(
                                text = "正在端到端解密并解析预览…",
                                color = colors.mutedForeground,
                                fontSize = 12.5.sp,
                            )
                        }
                    }
                    error.isNotBlank() -> {
                        Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize().padding(16.dp)) {
                            Text(text = error, color = colors.destructive, fontSize = 12.5.sp)
                        }
                    }
                    file.isImage && bitmap != null -> {
                        Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize().padding(8.dp)) {
                            Image(
                                bitmap = bitmap.asImageBitmap(),
                                contentDescription = file.fileName,
                                contentScale = ContentScale.Fit,
                                modifier = Modifier.fillMaxSize(),
                            )
                        }
                    }
                    preview != null && preview.sheets.isNotEmpty() -> {
                        val sheet = preview.sheets.getOrNull(activeSheetIdx) ?: preview.sheets.first()
                        val headerRow = sheet.rows.firstOrNull().orEmpty()
                        val dataRows = sheet.rows.drop(1).take(120)
                        Column(modifier = Modifier.fillMaxSize()) {
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .horizontalScroll(rememberScrollState())
                                    .background(colors.muted.copy(alpha = 0.5f))
                                    .padding(horizontal = 10.dp, vertical = 6.dp),
                            ) {
                                preview.sheets.forEachIndexed { idx, s ->
                                    val sel = idx == activeSheetIdx
                                    Text(
                                        text = "${s.name} (${(s.totalRows - 1).coerceAtLeast(0)})",
                                        color = if (sel) colors.foreground else colors.mutedForeground,
                                        fontSize = 11.sp,
                                        fontWeight = if (sel) FontWeight.SemiBold else FontWeight.Normal,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(if (sel) colors.background else Color.Transparent)
                                            .clickable { activeSheetIdx = idx }
                                            .padding(horizontal = 8.dp, vertical = 4.dp),
                                    )
                                }
                            }
                            Column(
                                modifier = Modifier
                                    .weight(1f)
                                    .verticalScroll(rememberScrollState())
                                    .horizontalScroll(rememberScrollState())
                                    .padding(8.dp),
                            ) {
                                if (headerRow.isNotEmpty()) {
                                    Row(
                                        modifier = Modifier
                                            .background(colors.muted.copy(alpha = 0.7f))
                                            .padding(vertical = 5.dp),
                                    ) {
                                        headerRow.forEach { h ->
                                            Text(
                                                text = h.ifBlank { "-" },
                                                color = colors.foreground,
                                                fontSize = 11.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier
                                                    .widthIn(min = 84.dp, max = 160.dp)
                                                    .padding(horizontal = 6.dp),
                                            )
                                        }
                                    }
                                }
                                dataRows.forEachIndexed { ri, row ->
                                    Row(
                                        modifier = Modifier
                                            .background(if (ri % 2 == 1) colors.muted.copy(alpha = 0.22f) else Color.Transparent)
                                            .padding(vertical = 4.dp),
                                    ) {
                                        for (ci in 0 until maxOf(headerRow.size, row.size)) {
                                            Text(
                                                text = row.getOrNull(ci).orEmpty(),
                                                color = colors.foreground.copy(alpha = 0.9f),
                                                fontSize = 11.sp,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier
                                                    .widthIn(min = 84.dp, max = 160.dp)
                                                    .padding(horizontal = 6.dp),
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                    preview != null && preview.kind == "markdown" -> {
                        Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(12.dp),
                        ) {
                            SelectionContainer {
                                MarkdownText(text = preview.text, color = colors.foreground)
                            }
                        }
                    }
                    preview != null && preview.docLines.isNotEmpty() -> {
                        Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(12.dp),
                        ) {
                            SelectionContainer {
                                MarkdownText(
                                    text = preview.docLines.joinToString("\n\n"),
                                    color = colors.foreground,
                                )
                            }
                        }
                    }
                    preview != null && (preview.kind == "text" || preview.kind == "html") -> {
                        Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .horizontalScroll(rememberScrollState())
                                .padding(12.dp),
                        ) {
                            SelectionContainer {
                                Text(
                                    text = preview.text,
                                    color = colors.foreground,
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 11.5.sp,
                                    lineHeight = 17.sp,
                                )
                            }
                        }
                    }
                    preview != null && preview.archiveEntries.isNotEmpty() -> {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(12.dp),
                        ) {
                            preview.archiveEntries.forEach { line ->
                                Text(
                                    text = line,
                                    color = colors.foreground,
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 11.5.sp,
                                )
                            }
                        }
                    }
                    else -> {
                        Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize().padding(18.dp)) {
                            Text(
                                text = preview?.error?.ifBlank { null }
                                    ?: "该文件类型建议点击下方「保存」后用本机应用打开",
                                color = colors.mutedForeground,
                                fontSize = 12.5.sp,
                            )
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(10.dp))

            // Footer Actions
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.brand.copy(alpha = 0.14f))
                        .clickable(onClick = onReuse)
                        .padding(vertical = 9.dp),
                ) {
                    Text(
                        text = "引用给智能体",
                        color = colors.brandBright,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.foreground)
                        .clickable(onClick = onDownload)
                        .padding(vertical = 9.dp),
                ) {
                    Text(
                        text = "保存原文件",
                        color = colors.background,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun GroupMessageRowAndroid(
    groupId: String,
    ev: GroupMessageItem,
    mine: Boolean,
    isAgent: Boolean,
    groupedWithPrev: Boolean,
    quotedEvent: GroupMessageItem?,
    highlighted: Boolean,
    isFailedAgent: Boolean,
    isFailedResolved: Boolean,
    failedTurnsForSeq: List<GroupFailedTurnItem>,
    retryingKey: String?,
    onRetry: (Long, String?) -> Unit,
    onJumpToSeq: (Long) -> Unit,
    onQuote: () -> Unit,
    onMention: () -> Unit,
    onCopy: () -> Unit,
    onPreviewImage: (GroupFileItem) -> Unit,
    onReuseFile: (GroupFileItem) -> Unit,
    onDownloadFile: (GroupFileItem) -> Unit,
    onLongPress: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var copied by remember(ev.seq, ev.body) { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1200)
            copied = false
        }
    }

    val longPressMod = Modifier.combinedClickable(
        interactionSource = remember { MutableInteractionSource() },
        indication = null,
        onClick = {},
        onLongClick = onLongPress,
    )

    val hostName = ev.senderName.ifBlank { shortGroupNode(ev.senderNodeId) }
    val displayName = ev.senderDisplayName()
    val clockText = formatGroupClock(ev.createdAt)
    val isLocked = ev.e2eeStatus == "locked" || ev.e2eeStatus == "decrypt_failed"

    if (mine) {
        BoxWithConstraints(modifier = modifier.fillMaxWidth()) {
            val bubbleMax = minOf(maxWidth * 0.86f, 520.dp)
            val shape = RoundedCornerShape(topStart = 18.dp, topEnd = 18.dp, bottomStart = 18.dp, bottomEnd = 5.dp)
            Column(
                horizontalAlignment = Alignment.End,
                modifier = Modifier
                    .fillMaxWidth()
                    .then(longPressMod),
            ) {
                Column(
                    modifier = Modifier
                        .widthIn(max = bubbleMax)
                        .clip(shape)
                        .background(if (isLocked) colors.destructive.copy(alpha = 0.08f) else colors.userBubble)
                        .border(
                            width = if (highlighted) 1.5.dp else 1.dp,
                            color = if (highlighted) colors.brandBright else colors.userBubbleBorder.copy(alpha = 0.8f),
                            shape = shape,
                        )
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                ) {
                    if (ev.replyToSeq != null) {
                        QuotePreviewChipAndroid(
                            targetSeq = ev.replyToSeq,
                            quotedEvent = quotedEvent,
                            accentColor = colors.foreground.copy(alpha = 0.45f),
                            onClick = { onJumpToSeq(ev.replyToSeq) },
                        )
                        Spacer(modifier = Modifier.height(6.dp))
                    }
                    if (isLocked) {
                        Text(text = ev.body, color = colors.mutedForeground, fontSize = 13.sp)
                    } else {
                        SelectionContainer {
                            MarkdownText(text = ev.body, color = colors.foreground)
                        }
                    }
                    GroupMessageFilesAndroid(
                        groupId = groupId,
                        files = ev.files,
                        onPreviewImage = onPreviewImage,
                        onReuseFile = onReuseFile,
                        onDownloadFile = onDownloadFile,
                    )
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                    modifier = Modifier.padding(top = 1.dp, end = 2.dp),
                ) {
                    if (clockText.isNotBlank()) {
                        Text(
                            text = clockText,
                            color = colors.mutedForeground.copy(alpha = 0.72f),
                            fontSize = 10.5.sp,
                            modifier = Modifier.padding(end = 4.dp),
                        )
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(32.dp)
                            .clip(CircleShape)
                            .bouncyClickable(pressedScale = 0.88f, onClick = onQuote),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_corner_up_left),
                            contentDescription = "引用回复",
                            tint = colors.mutedForeground.copy(alpha = 0.78f),
                            modifier = Modifier.size(14.dp),
                        )
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(32.dp)
                            .clip(CircleShape)
                            .bouncyClickable(pressedScale = 0.88f) {
                                haptics.tick()
                                onCopy()
                                copied = true
                            },
                    ) {
                        AnimatedContent(
                            targetState = copied,
                            transitionSpec = {
                                (scaleIn(initialScale = 0.75f, animationSpec = tween(140)) + fadeIn(tween(140))) togetherWith
                                    (scaleOut(targetScale = 0.75f, animationSpec = tween(100)) + fadeOut(tween(100)))
                            },
                            label = "group-mine-copy",
                        ) { isCopied ->
                            if (isCopied) {
                                Icon(
                                    imageVector = Icons.Filled.Check,
                                    contentDescription = "已复制",
                                    tint = colors.statusOnline,
                                    modifier = Modifier.size(14.dp),
                                )
                            } else {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_copy),
                                    contentDescription = "复制",
                                    tint = colors.mutedForeground.copy(alpha = 0.78f),
                                    modifier = Modifier.size(14.dp),
                                )
                            }
                        }
                    }
                }
                if (failedTurnsForSeq.isNotEmpty()) {
                    FailedTurnStripAndroid(
                        turns = failedTurnsForSeq,
                        alignEnd = true,
                        retryingKey = retryingKey,
                        onRetry = onRetry,
                        modifier = Modifier.padding(top = 5.dp),
                    )
                }
            }
        }
    } else if (isAgent) {
        // Agent Reply: Editorial Borderless Astmora 1v1 Flow (matching WorkbenchRoot MessageBubble)
        val tint = senderTintColor(ev.senderAgentId.ifBlank { displayName })
        Column(
            modifier = modifier
                .fillMaxWidth()
                .then(
                    if (highlighted) {
                        Modifier
                            .clip(RoundedCornerShape(12.dp))
                            .border(1.5.dp, colors.brandBright, RoundedCornerShape(12.dp))
                            .padding(8.dp)
                    } else {
                        Modifier
                    },
                )
                .then(longPressMod),
        ) {
            if (!groupedWithPrev) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    modifier = Modifier.padding(bottom = 6.dp),
                ) {
                    Box(modifier = Modifier.clickable(onClick = onMention)) {
                        Face(
                            name = displayName,
                            seed = ev.senderAgentId.ifBlank { displayName },
                            size = 24.dp,
                            fontSize = 10.sp,
                        )
                    }
                    Text(
                        text = displayName,
                        color = colors.foreground,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.clickable(onClick = onMention),
                    )
                    Text(
                        text = "· $hostName",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                }
            }

            if (ev.replyToSeq != null) {
                QuotePreviewChipAndroid(
                    targetSeq = ev.replyToSeq,
                    quotedEvent = quotedEvent,
                    accentColor = colors.mutedForeground,
                    onClick = { onJumpToSeq(ev.replyToSeq) },
                )
                Spacer(modifier = Modifier.height(8.dp))
            }
            if (isLocked) {
                Text(text = ev.body, color = colors.mutedForeground, fontSize = 13.sp)
            } else if (isFailedAgent) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.destructive.copy(alpha = 0.08f))
                        .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(12.dp))
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                ) {
                    Text(
                        text = ev.body,
                        color = colors.destructive,
                        fontSize = 13.sp,
                        lineHeight = 18.sp,
                    )
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        val targetSeq = ev.replyToSeq ?: ev.seq
                        val targetAid = ev.senderAgentId.ifBlank { null }
                        val busy = retryingKey == "$targetSeq:${targetAid.orEmpty()}"
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.card)
                                .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                                .clickable(enabled = retryingKey == null) {
                                    onRetry(targetSeq, targetAid)
                                }
                                .padding(horizontal = 10.dp, vertical = 5.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                                contentDescription = "重试",
                                tint = colors.foreground,
                                modifier = Modifier.size(12.dp),
                            )
                            Text(
                                text = if (busy) "重试中…" else "重试",
                                color = colors.foreground,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        if (isFailedResolved) {
                            Text(
                                text = "已重试解决",
                                color = colors.statusOnline,
                                fontSize = 11.5.sp,
                            )
                        }
                    }
                }
            } else {
                // 正常群聊消息直接全文展示，仅系统/回调插入消息支持折叠查看
                val injectedMeta = remember(ev.body) { classifyAndroidSystemInjectedMessage(ev.body) }
                if (injectedMeta != null) {
                    var cardExpanded by remember(ev.seq, ev.senderAgentId, ev.senderNodeId) { mutableStateOf(false) }
                    val cardShown = if (!cardExpanded) "${injectedMeta.badge} · ${injectedMeta.preview}" else ev.body
                    SelectionContainer {
                        MarkdownText(
                            text = cardShown,
                            color = if (cardExpanded) colors.foreground else colors.mutedForeground,
                            roomy = cardExpanded,
                        )
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .padding(top = 4.dp)
                            .clickable {
                                haptics.tick()
                                cardExpanded = !cardExpanded
                            },
                    ) {
                        Text(
                            text = if (cardExpanded) "收起" else "展开全文",
                            color = colors.brandBright,
                            fontSize = 12.sp,
                        )
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_chevron_down),
                            contentDescription = null,
                            tint = colors.brandBright,
                            modifier = Modifier.size(13.dp),
                        )
                    }
                } else {
                    SelectionContainer {
                        MarkdownText(
                            text = ev.body,
                            color = colors.foreground,
                            roomy = true,
                        )
                    }
                }
            }
            GroupMessageFilesAndroid(
                groupId = groupId,
                files = ev.files,
                onPreviewImage = onPreviewImage,
                onReuseFile = onReuseFile,
                onDownloadFile = onDownloadFile,
            )

            // Quiet 1v1 TurnFooter-style action row (32dp accessible touch targets)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier.padding(top = 2.dp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(32.dp)
                        .clip(CircleShape)
                        .bouncyClickable(pressedScale = 0.88f) {
                            haptics.tick()
                            onCopy()
                            copied = true
                        },
                ) {
                    if (copied) {
                        Icon(
                            imageVector = Icons.Filled.Check,
                            contentDescription = "已复制",
                            tint = colors.statusOnline,
                            modifier = Modifier.size(14.dp),
                        )
                    } else {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_copy),
                            contentDescription = "复制",
                            tint = colors.mutedForeground.copy(alpha = 0.8f),
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(32.dp)
                        .clip(CircleShape)
                        .bouncyClickable(pressedScale = 0.88f, onClick = onQuote),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_corner_up_left),
                        contentDescription = "追问",
                        tint = colors.mutedForeground.copy(alpha = 0.8f),
                        modifier = Modifier.size(14.dp),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(32.dp)
                        .clip(CircleShape)
                        .bouncyClickable(pressedScale = 0.88f, onClick = onMention),
                ) {
                    Text(
                        text = "@",
                        color = colors.mutedForeground.copy(alpha = 0.85f),
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                if (clockText.isNotBlank()) {
                    Text(
                        text = clockText,
                        color = colors.mutedForeground.copy(alpha = 0.72f),
                        fontSize = 11.sp,
                        modifier = Modifier.padding(start = 4.dp),
                    )
                }
            }
        }
    } else {
        // Other Human Peer Message
        val tint = senderTintColor(ev.senderNodeId)
        val shape = RoundedCornerShape(topStart = 5.dp, topEnd = 18.dp, bottomStart = 18.dp, bottomEnd = 18.dp)
        BoxWithConstraints(modifier = modifier.fillMaxWidth()) {
            val bubbleMax = minOf(maxWidth * 0.82f, 520.dp)
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .then(longPressMod),
            ) {
                if (groupedWithPrev) {
                    Spacer(modifier = Modifier.width(30.dp))
                } else {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .padding(top = 2.dp)
                            .size(30.dp)
                            .clip(RoundedCornerShape(9.dp))
                            .background(tint.copy(alpha = 0.14f))
                            .border(1.dp, tint.copy(alpha = 0.25f), RoundedCornerShape(9.dp))
                            .clickable(onClick = onMention),
                    ) {
                        Text(
                            text = displayName.take(1).uppercase(),
                            color = tint,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }

                Column(modifier = Modifier.weight(1f)) {
                    if (!groupedWithPrev) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.padding(bottom = 3.dp),
                        ) {
                            Text(
                                text = displayName,
                                color = colors.foreground.copy(alpha = 0.9f),
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            if (clockText.isNotBlank()) {
                                Text(
                                    text = clockText,
                                    color = colors.mutedForeground.copy(alpha = 0.75f),
                                    fontSize = 10.5.sp,
                                )
                            }
                        }
                    }
                    Column(
                        modifier = Modifier
                            .widthIn(max = bubbleMax)
                            .clip(shape)
                            .background(colors.card)
                            .border(
                                width = if (highlighted) 1.5.dp else 1.dp,
                                color = if (highlighted) colors.brandBright else colors.border,
                                shape = shape,
                            )
                            .padding(horizontal = 13.dp, vertical = 9.dp),
                    ) {
                        if (ev.replyToSeq != null) {
                            QuotePreviewChipAndroid(
                                targetSeq = ev.replyToSeq,
                                quotedEvent = quotedEvent,
                                accentColor = colors.mutedForeground,
                                onClick = { onJumpToSeq(ev.replyToSeq) },
                            )
                            Spacer(modifier = Modifier.height(6.dp))
                        }
                        if (isLocked) {
                            Text(text = ev.body, color = colors.mutedForeground, fontSize = 13.sp)
                        } else {
                            SelectionContainer {
                                MarkdownText(text = ev.body, color = colors.foreground)
                            }
                        }
                        GroupMessageFilesAndroid(
                            groupId = groupId,
                            files = ev.files,
                            onPreviewImage = onPreviewImage,
                            onReuseFile = onReuseFile,
                            onDownloadFile = onDownloadFile,
                        )
                    }
                    if (failedTurnsForSeq.isNotEmpty()) {
                        FailedTurnStripAndroid(
                            turns = failedTurnsForSeq,
                            alignEnd = false,
                            retryingKey = retryingKey,
                            onRetry = onRetry,
                            modifier = Modifier.padding(top = 5.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun FailedTurnStripAndroid(
    turns: List<GroupFailedTurnItem>,
    alignEnd: Boolean,
    retryingKey: String?,
    onRetry: (Long, String?) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        horizontalAlignment = if (alignEnd) Alignment.End else Alignment.Start,
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier.fillMaxWidth(),
    ) {
        turns.forEach { ft ->
            val busy = retryingKey == "${ft.triggerSeq}:${ft.agentId}"
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.destructive.copy(alpha = 0.08f))
                    .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 5.dp),
            ) {
                Text(
                    text = "${ft.agentName.ifBlank { ft.agentId }} 回复失败：${ft.error}",
                    color = colors.destructive,
                    fontSize = 11.5.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(3.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.card)
                        .clickable(enabled = retryingKey == null) {
                            onRetry(ft.triggerSeq, ft.agentId)
                        }
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                        contentDescription = "重试",
                        tint = colors.foreground,
                        modifier = Modifier.size(11.dp),
                    )
                    Text(
                        text = if (busy) "重试中" else "重试",
                        color = colors.foreground,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
    }
}

@Composable
private fun QuotePreviewChipAndroid(
    targetSeq: Long,
    quotedEvent: GroupMessageItem?,
    accentColor: Color,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(colors.muted.copy(alpha = 0.65f))
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 5.dp),
    ) {
        Box(
            modifier = Modifier
                .width(2.5.dp)
                .height(14.dp)
                .clip(RoundedCornerShape(2.dp))
                .background(accentColor),
        )
        Text(
            text = quotedEvent?.senderDisplayName() ?: "#$targetSeq",
            color = colors.foreground.copy(alpha = 0.85f),
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
        Text(
            text = quotedEvent?.let { singleLineGroupExcerpt(it.body, 48) } ?: "查看原消息",
            color = colors.mutedForeground,
            fontSize = 11.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun GroupAgentTypingRowAndroid(
    agentName: String,
    statusText: String = "正在思考…",
    toolPreview: String = "",
    startedAtMs: Long = 0L,
    onStop: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val transition = rememberInfiniteTransition(label = "group-agent-typing")
    val alpha by transition.animateFloat(
        initialValue = 0.3f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 680, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "typing-pulse",
    )
    var elapsedSec by remember(startedAtMs) {
        mutableStateOf(
            if (startedAtMs > 0L) ((System.currentTimeMillis() - startedAtMs) / 1000L).toInt().coerceAtLeast(0) else 0,
        )
    }
    LaunchedEffect(startedAtMs) {
        while (true) {
            delay(1000)
            elapsedSec = if (startedAtMs > 0L) {
                ((System.currentTimeMillis() - startedAtMs) / 1000L).toInt().coerceAtLeast(0)
            } else {
                elapsedSec + 1
            }
        }
    }
    Row(
        verticalAlignment = Alignment.Top,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier.fillMaxWidth(),
    ) {
        Box(modifier = Modifier.padding(top = 3.dp)) {
            AstmoraVectorFace(
                name = agentName,
                seed = agentName,
                size = 28.dp,
                fontSize = 11.sp,
                surfaceColor = colors.chat,
                running = true,
            )
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(3.dp),
            modifier = Modifier
                .weight(1f, fill = false)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .padding(horizontal = 12.dp, vertical = 7.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(colors.brandBright.copy(alpha = alpha)),
                )
                LiveShimmerLabel(
                    text = "$agentName $statusText",
                    color = colors.foreground,
                    shimmerColor = colors.brandBright,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier.weight(1f, fill = false),
                )
                Text(
                    text = "${elapsedSec}s",
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                )
                if (onStop != null) {
                    Text(
                        text = "停止",
                        color = colors.destructive,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.destructive.copy(alpha = 0.10f))
                            .bouncyClickable(pressedScale = 0.94f, onClick = onStop)
                            .padding(horizontal = 7.dp, vertical = 2.dp),
                    )
                }
            }
            if (toolPreview.isNotBlank()) {
                Text(
                    text = toolPreview,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(start = 15.dp),
                )
            }
        }
    }
}

@Composable
private fun GroupBackgroundTaskRowAndroid(
    task: GroupBackgroundTaskItem,
    onStop: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(colors.muted.copy(alpha = 0.55f))
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .padding(horizontal = 11.dp, vertical = 8.dp),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_lucide_split),
            contentDescription = null,
            tint = colors.statusOnline,
            modifier = Modifier.size(14.dp),
        )
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = "${task.agentName} · 子窗口后台处理中",
                color = colors.foreground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
            )
            if (task.goal.isNotBlank()) {
                Text(
                    text = task.goal,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Text(
            text = "停止",
            color = colors.destructive,
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
            modifier = Modifier
                .clip(RoundedCornerShape(6.dp))
                .background(colors.destructive.copy(alpha = 0.10f))
                .clickable(onClick = onStop)
                .padding(horizontal = 7.dp, vertical = 3.dp),
        )
    }
}

@Composable
private fun GroupMessageActionDialog(
    ev: GroupMessageItem,
    canMention: Boolean,
    canRetry: Boolean,
    onDismiss: () -> Unit,
    onRetry: () -> Unit,
    onQuote: () -> Unit,
    onMention: () -> Unit,
    onCopy: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val snippet = remember(ev.body) { singleLineGroupExcerpt(ev.body, 96) }

    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = ev.senderDisplayName(),
        headerExtra = if (snippet.isNotBlank()) {
            {
                Text(
                    text = snippet,
                    color = colors.mutedForeground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 16.dp, top = 8.dp, end = 16.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.muted.copy(alpha = 0.6f))
                        .padding(horizontal = 12.dp, vertical = 9.dp),
                )
            }
        } else {
            null
        },
    ) {
        WorkbenchGroupedSurface(containerColor = colors.card) {
            if (canRetry) {
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_refresh_cw,
                    title = "重新触发智能体回复",
                    subtitle = "重新运行本机群智能体生成并回复",
                    onClick = onRetry,
                )
                WorkbenchInsetDivider(startIndent = 60.dp)
            }
            WorkbenchActionSheetRow(
                iconRes = R.drawable.ic_lucide_corner_up_left,
                title = if (ev.senderType == "agent") "追问 / 引用回复" else "引用回复",
                subtitle = if (ev.senderType == "agent") "引用本条并自动 @ 该智能体" else "带着原消息上下文回复",
                onClick = onQuote,
            )
            if (canMention) {
                WorkbenchInsetDivider(startIndent = 60.dp)
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_users,
                    title = "@ ${ev.senderDisplayName()}",
                    subtitle = "在输入框提及该对象",
                    onClick = onMention,
                )
            }
            WorkbenchInsetDivider(startIndent = 60.dp)
            WorkbenchActionSheetRow(
                iconRes = R.drawable.ic_lucide_copy,
                title = "复制全文",
                subtitle = "复制原始 Markdown 文本到剪贴板",
                onClick = onCopy,
            )
        }
    }
}

@Composable
private fun GroupInspectorBottomSheet(
    group: GroupItemData,
    tab: AndroidInspectorTab,
    onTabChange: (AndroidInspectorTab) -> Unit,
    selfNodeId: String,
    selfDeviceName: String,
    hasKey: Boolean,
    filesPage: GroupFilesPageData,
    uploadingFile: Boolean,
    groupAgents: List<GroupAgentItem>,
    localAgents: List<AgentSummary>,
    members: List<GroupMemberItem>,
    requests: List<GroupJoinRequestItem>,
    onDismiss: () -> Unit,
    onUploadSpaceFile: () -> Unit,
    onReuseSpaceFile: (GroupFileItem) -> Unit,
    onPreviewSpaceFile: (GroupFileItem) -> Unit,
    onDownloadSpaceFile: (GroupFileItem) -> Unit,
    onDeleteSpaceFile: (GroupFileItem) -> Unit,
    onAskAgent: (GroupAgentItem) -> Unit,
    onAddLocalAgent: (AgentSummary) -> Unit,
    onRemoveAgent: (GroupAgentItem) -> Unit,
    onReviewRequest: (String, Boolean) -> Unit,
    onOpenInvite: () -> Unit,
    onCopyGroupId: () -> Unit,
    onGroupUpdated: (newName: String?, newDesc: String?) -> Unit,
    onGroupRemoved: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val addableAgents = remember(localAgents, groupAgents, selfNodeId) {
        localAgents.filter { la -> groupAgents.none { ga -> ga.nodeId == selfNodeId && ga.agentId == la.id } }
    }
    val myRole = members.find { it.nodeId == selfNodeId }?.role.orEmpty()
    val canManage = myRole == "owner" || myRole == "admin"
    val sortedMembers = remember(members) {
        members.sortedWith(
            compareByDescending<GroupMemberItem> { it.role == "owner" }
                .thenByDescending { it.online }
                .thenBy { it.deviceName },
        )
    }

    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = group.name,
        subtitle = if (group.isLocalOnly) "本地多智能体群聊" else "${members.size} 位成员 · ${groupAgents.size} 个智能体",
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 520.dp)
                .padding(horizontal = 16.dp),
        ) {
                // Segmented Tab Bar
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.muted.copy(alpha = 0.7f))
                        .padding(4.dp),
                ) {
                    @Composable
                    fun TabPill(target: AndroidInspectorTab, title: String) {
                        val selected = tab == target
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(9.dp))
                                .background(if (selected) colors.background else Color.Transparent)
                                .clickable { onTabChange(target) }
                                .padding(vertical = 7.dp),
                        ) {
                            Text(
                                text = title,
                                color = if (selected) colors.foreground else colors.mutedForeground,
                                fontSize = 12.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            )
                        }
                    }
                    TabPill(AndroidInspectorTab.Files, "文件 (${filesPage.files.size})")
                    TabPill(AndroidInspectorTab.Agents, "智能体 (${groupAgents.size})")
                    if (!group.isLocalOnly) {
                        TabPill(
                            AndroidInspectorTab.Members,
                            if (requests.isNotEmpty()) "成员 (${requests.size}待审)" else "成员 (${members.size})",
                        )
                    }
                    TabPill(AndroidInspectorTab.Settings, "设置")
                }

                Spacer(modifier = Modifier.height(12.dp))

                Column(
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(bottom = 12.dp),
                ) {
                    when (tab) {
                        AndroidInspectorTab.Files -> {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_cloud_check),
                                        contentDescription = null,
                                        tint = if (filesPage.storageBackend == "s3") colors.statusOnline else colors.mutedForeground,
                                        modifier = Modifier.size(14.dp),
                                    )
                                    Text(
                                        text = if (filesPage.storageBackend == "s3") "S3 加密云盘" else "Hub 本地加密",
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                    )
                                }
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.brand)
                                        .bouncyClickable(pressedScale = 0.95f) {
                                            if (!uploadingFile) onUploadSpaceFile()
                                        }
                                        .padding(horizontal = 10.dp, vertical = 5.dp),
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_plus),
                                        contentDescription = null,
                                        tint = colors.onBrand,
                                        modifier = Modifier.size(12.dp),
                                    )
                                    Text(
                                        text = if (uploadingFile) "上传中…" else "上传文件",
                                        color = colors.onBrand,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                }
                            }

                            if (filesPage.files.isEmpty()) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                        .padding(vertical = 22.dp, horizontal = 14.dp),
                                ) {
                                    Text(
                                        text = "群空间暂无文件。在聊天中发送或点击右上角上传，文件将端到端加密保存，可随时复用并 @智能体 分析。",
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                        lineHeight = 18.sp,
                                    )
                                }
                            } else {
                                filesPage.files.forEach { f ->
                                    val canDelete = canManage || f.uploaderNodeId == selfNodeId
                                    val (badgeLabel, badgeTint) = groupFileBadgeInfo(f.fileName, f.mimeType)
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(8.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(13.dp))
                                            .background(colors.card)
                                            .border(1.dp, colors.border, RoundedCornerShape(13.dp))
                                            .clickable { onPreviewSpaceFile(f) }
                                            .padding(11.dp),
                                    ) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(9.dp),
                                        ) {
                                            Box(
                                                contentAlignment = Alignment.Center,
                                                modifier = Modifier
                                                    .size(36.dp)
                                                    .clip(RoundedCornerShape(9.dp))
                                                    .background(badgeTint.copy(alpha = 0.14f))
                                                    .border(1.dp, badgeTint.copy(alpha = 0.25f), RoundedCornerShape(9.dp)),
                                            ) {
                                                Text(
                                                    text = badgeLabel,
                                                    color = badgeTint,
                                                    fontSize = 9.5.sp,
                                                    fontWeight = FontWeight.Bold,
                                                    maxLines = 1,
                                                )
                                            }
                                            Column(modifier = Modifier.weight(1f)) {
                                                Text(
                                                    text = f.fileName,
                                                    color = colors.foreground,
                                                    fontSize = 13.sp,
                                                    fontWeight = FontWeight.Medium,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                                Text(
                                                    text = "${formatGroupFileSize(f.sizeBytes)} · ${f.uploaderName.ifBlank { shortGroupNode(f.uploaderNodeId) }}${if (f.encrypted) " · E2EE" else ""}",
                                                    color = colors.mutedForeground,
                                                    fontSize = 11.sp,
                                                )
                                            }
                                        }
                                        Row(
                                            horizontalArrangement = Arrangement.spacedBy(7.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            Text(
                                                text = "预览",
                                                color = colors.foreground,
                                                fontSize = 11.5.sp,
                                                fontWeight = FontWeight.Medium,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(7.dp))
                                                    .background(colors.muted)
                                                    .clickable { onPreviewSpaceFile(f) }
                                                    .padding(horizontal = 9.dp, vertical = 4.dp),
                                            )
                                            Text(
                                                text = "引用给智能体",
                                                color = colors.brandBright,
                                                fontSize = 11.5.sp,
                                                fontWeight = FontWeight.Medium,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(7.dp))
                                                    .background(colors.brand.copy(alpha = 0.14f))
                                                    .clickable { onReuseSpaceFile(f) }
                                                    .padding(horizontal = 9.dp, vertical = 4.dp),
                                            )
                                            Text(
                                                text = "下载",
                                                color = colors.mutedForeground,
                                                fontSize = 11.5.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(7.dp))
                                                    .border(1.dp, colors.border, RoundedCornerShape(7.dp))
                                                    .clickable { onDownloadSpaceFile(f) }
                                                    .padding(horizontal = 8.dp, vertical = 3.5.dp),
                                            )
                                            if (canDelete) {
                                                Spacer(modifier = Modifier.weight(1f))
                                                Text(
                                                    text = "删除",
                                                    color = colors.destructive,
                                                    fontSize = 11.5.sp,
                                                    modifier = Modifier
                                                        .clickable { onDeleteSpaceFile(f) }
                                                        .padding(horizontal = 4.dp, vertical = 3.dp),
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        AndroidInspectorTab.Agents -> {
                            if (groupAgents.isEmpty()) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                        .padding(vertical = 18.dp, horizontal = 12.dp),
                                ) {
                                    Text(
                                        text = "群里还没有智能体，从下方把当前主机的智能体拉入即可 @ 问答",
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                    )
                                }
                            } else {
                                groupAgents.forEach { ga ->
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(6.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(14.dp))
                                            .background(colors.card)
                                            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                            .padding(12.dp),
                                    ) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                                        ) {
                                            Face(
                                                name = ga.displayName,
                                                seed = ga.agentId,
                                                size = 34.dp,
                                                fontSize = 13.sp,
                                            )
                                            Column(modifier = Modifier.weight(1f)) {
                                                Text(
                                                    text = ga.displayName,
                                                    color = colors.foreground,
                                                    fontSize = 14.sp,
                                                    fontWeight = FontWeight.SemiBold,
                                                )
                                                Text(
                                                    text = "${ga.deviceName} · ${ga.agentId}",
                                                    color = colors.mutedForeground,
                                                    fontSize = 11.sp,
                                                )
                                            }
                                            Box(
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(8.dp))
                                                    .background(colors.brand.copy(alpha = 0.14f))
                                                    .clickable { onAskAgent(ga) }
                                                    .padding(horizontal = 10.dp, vertical = 5.dp),
                                            ) {
                                                Text("@ 提问", color = colors.brandBright, fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
                                            }
                                            if (canManage || ga.nodeId == selfNodeId) {
                                                Text(
                                                    text = "移出",
                                                    color = colors.destructive,
                                                    fontSize = 11.5.sp,
                                                    modifier = Modifier
                                                        .clickable { onRemoveAgent(ga) }
                                                        .padding(horizontal = 4.dp, vertical = 4.dp),
                                                )
                                            }
                                        }
                                        if (ga.role.isNotBlank()) {
                                            Text(
                                                text = ga.role,
                                                color = colors.mutedForeground,
                                                fontSize = 11.5.sp,
                                                maxLines = 2,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }
                                }
                            }

                            Text(
                                text = "添加当前主机（${selfDeviceName.ifBlank { "本机" }}）智能体",
                                color = colors.mutedForeground,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.padding(top = 4.dp),
                            )
                            if (addableAgents.isEmpty()) {
                                Text("当前主机所有智能体均已加入本群。", color = colors.mutedForeground, fontSize = 12.sp)
                            } else {
                                addableAgents.forEach { la ->
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(12.dp))
                                            .background(colors.muted.copy(alpha = 0.55f))
                                            .padding(horizontal = 12.dp, vertical = 9.dp),
                                    ) {
                                        Face(
                                            name = la.name.ifBlank { la.id },
                                            seed = la.id,
                                            size = 30.dp,
                                            fontSize = 12.sp,
                                        )
                                        Column(modifier = Modifier.weight(1f)) {
                                            Text(
                                                text = la.name.ifBlank { la.id },
                                                color = colors.foreground,
                                                fontSize = 13.5.sp,
                                                fontWeight = FontWeight.Medium,
                                            )
                                            Text(text = la.id, color = colors.mutedForeground, fontSize = 11.sp)
                                        }
                                        Box(
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(colors.brand)
                                                .bouncyClickable(pressedScale = 0.94f) { onAddLocalAgent(la) }
                                                .padding(horizontal = 11.dp, vertical = 5.dp),
                                        ) {
                                            Text("+ 添加", color = colors.onBrand, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold)
                                        }
                                    }
                                }
                            }
                        }

                        AndroidInspectorTab.Members -> {
                            if (requests.isNotEmpty()) {
                                Text("待审批入群申请 (${requests.size})", color = colors.foreground, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
                                requests.forEach { req ->
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.SpaceBetween,
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(12.dp))
                                            .background(colors.card)
                                            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                            .padding(10.dp),
                                    ) {
                                        Column(modifier = Modifier.weight(1f)) {
                                            Text(req.deviceName, color = colors.foreground, fontSize = 13.5.sp, fontWeight = FontWeight.Medium)
                                            if (req.message.isNotBlank()) {
                                                Text(req.message, color = colors.mutedForeground, fontSize = 11.5.sp)
                                            }
                                        }
                                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                            Box(
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(8.dp))
                                                    .background(colors.brand)
                                                    .bouncyClickable(pressedScale = 0.94f) { onReviewRequest(req.id, true) }
                                                    .padding(horizontal = 10.dp, vertical = 5.dp),
                                            ) {
                                                Text("批准", color = colors.onBrand, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold)
                                            }
                                            Box(
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(8.dp))
                                                    .background(colors.muted)
                                                    .clickable { onReviewRequest(req.id, false) }
                                                    .padding(horizontal = 10.dp, vertical = 5.dp),
                                            ) {
                                                Text("拒绝", color = colors.destructive, fontSize = 11.5.sp)
                                            }
                                        }
                                    }
                                }
                            }

                            sortedMembers.forEach { m ->
                                val tint = senderTintColor(m.nodeId)
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.card)
                                        .padding(horizontal = 10.dp, vertical = 8.dp),
                                ) {
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .size(32.dp)
                                            .clip(RoundedCornerShape(10.dp))
                                            .background(tint.copy(alpha = 0.14f)),
                                    ) {
                                        Text(
                                            text = m.deviceName.take(1).uppercase(),
                                            color = tint,
                                            fontSize = 12.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                    }
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = "${m.deviceName}${if (m.nodeId == selfNodeId) " (本主机)" else ""}",
                                            color = colors.foreground,
                                            fontSize = 13.5.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                        Text(
                                            text = "${if (m.online) "在线" else "离线"} · ${shortGroupNode(m.nodeId)}",
                                            color = colors.mutedForeground,
                                            fontSize = 11.sp,
                                        )
                                    }
                                    Text(
                                        text = when (m.role) {
                                            "owner" -> "群主"
                                            "admin" -> "管理员"
                                            else -> "成员"
                                        },
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                    )
                                }
                            }
                        }

                        AndroidInspectorTab.Settings -> {
                            val settingsContext = LocalContext.current
                            val settingsScope = rememberCoroutineScope()
                            var settingsData by remember(group.id) { mutableStateOf<GroupChatApi.GroupSettingsData?>(null) }
                            var settingsReload by remember(group.id) { mutableStateOf(0) }
                            var nameDraft by remember(group.id) { mutableStateOf(group.name) }
                            var descDraft by remember(group.id) { mutableStateOf(group.description) }
                            var reqApprovalDraft by remember(group.id) { mutableStateOf(true) }
                            var savingProfile by remember { mutableStateOf(false) }
                            var confirmAction by remember { mutableStateOf<String?>(null) }

                            LaunchedEffect(group.id, settingsReload) {
                                GroupChatApi.getSettings(group.id).onSuccess { d ->
                                    settingsData = d
                                    nameDraft = d.name.ifBlank { group.name }
                                    descDraft = d.description
                                    reqApprovalDraft = d.requireApproval
                                }
                            }

                            val effectiveRole = settingsData?.myRole?.ifBlank { myRole } ?: myRole
                            val isOwnerRole = effectiveRole == "owner"
                            val canEditProfile = isOwnerRole || effectiveRole == "admin"

                            fun updateLocalPref(
                                pinned: Boolean = settingsData?.pinned ?: false,
                                muted: Boolean = settingsData?.muted ?: false,
                                autoUpload: Boolean = settingsData?.autoUploadExports ?: true,
                                toastMsg: String,
                            ) {
                                val cur = settingsData
                                settingsScope.launch {
                                    GroupChatApi.updatePolicy(
                                        groupId = group.id,
                                        speakPolicy = cur?.speakPolicy ?: "mention_only",
                                        dailyWakeLimit = cur?.dailyWakeLimit ?: 20,
                                        autoUploadExports = autoUpload,
                                        customSpaceDir = cur?.customSpaceDir.orEmpty(),
                                        pinned = pinned,
                                        muted = muted,
                                    ).fold(
                                        onSuccess = {
                                            Toast.makeText(settingsContext, toastMsg, Toast.LENGTH_SHORT).show()
                                            settingsReload += 1
                                            onGroupUpdated(null, null)
                                        },
                                        onFailure = {
                                            Toast.makeText(settingsContext, it.message ?: "保存失败", Toast.LENGTH_SHORT).show()
                                        },
                                    )
                                }
                            }

                            @Composable
                            fun SettingToggleRow(title: String, subtitle: String, checked: Boolean, enabled: Boolean = true, onToggle: (Boolean) -> Unit) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(colors.muted.copy(alpha = 0.45f))
                                        .clickable(enabled = enabled) { onToggle(!checked) }
                                        .padding(horizontal = 12.dp, vertical = 10.dp),
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(title, color = colors.foreground, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                                        Text(subtitle, color = colors.mutedForeground, fontSize = 11.sp)
                                    }
                                    WorkbenchSwitch(
                                        checked = checked,
                                        onCheckedChange = onToggle,
                                        enabled = enabled,
                                    )
                                }
                            }

                            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                // 1. Group Profile
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(14.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                        .padding(14.dp),
                                ) {
                                    Text("群基本信息", color = colors.foreground, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                                    Box(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(9.dp))
                                            .background(colors.muted.copy(alpha = 0.6f))
                                            .padding(horizontal = 10.dp, vertical = 8.dp),
                                    ) {
                                        BasicTextField(
                                            value = nameDraft,
                                            onValueChange = { if (canEditProfile) nameDraft = it },
                                            enabled = canEditProfile,
                                            singleLine = true,
                                            textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                                            modifier = Modifier.fillMaxWidth(),
                                        )
                                    }
                                    Box(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(9.dp))
                                            .background(colors.muted.copy(alpha = 0.6f))
                                            .padding(horizontal = 10.dp, vertical = 8.dp),
                                    ) {
                                        if (descDraft.isEmpty()) {
                                            Text("群简介 / 公告", color = colors.mutedForeground, fontSize = 12.sp)
                                        }
                                        BasicTextField(
                                            value = descDraft,
                                            onValueChange = { if (canEditProfile) descDraft = it },
                                            enabled = canEditProfile,
                                            textStyle = TextStyle(color = colors.foreground, fontSize = 12.sp),
                                            modifier = Modifier.fillMaxWidth(),
                                        )
                                    }
                                    SettingToggleRow(
                                        title = "入群需群主/管理员审批",
                                        subtitle = "关闭后持有邀请链接可直接入群",
                                        checked = reqApprovalDraft,
                                        enabled = canEditProfile,
                                        onToggle = { reqApprovalDraft = it },
                                    )
                                    if (canEditProfile) {
                                        Box(
                                            contentAlignment = Alignment.Center,
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .clip(RoundedCornerShape(10.dp))
                                                .background(colors.brand)
                                                .bouncyClickable(pressedScale = 0.98f) {
                                                    if (savingProfile || nameDraft.isBlank()) return@bouncyClickable
                                                    savingProfile = true
                                                    settingsScope.launch {
                                                        GroupChatApi.updateGroup(
                                                            group.id,
                                                            nameDraft,
                                                            descDraft,
                                                            reqApprovalDraft,
                                                        ).fold(
                                                            onSuccess = {
                                                                Toast.makeText(settingsContext, "群信息已更新", Toast.LENGTH_SHORT).show()
                                                                settingsReload += 1
                                                                onGroupUpdated(nameDraft.trim(), descDraft.trim())
                                                            },
                                                            onFailure = {
                                                                Toast.makeText(settingsContext, it.message ?: "更新失败", Toast.LENGTH_SHORT).show()
                                                            },
                                                        )
                                                        savingProfile = false
                                                    }
                                                }
                                                .padding(vertical = 9.dp),
                                        ) {
                                            Text(
                                                text = if (savingProfile) "保存中…" else "保存群信息修改",
                                                color = colors.onBrand,
                                                fontSize = 12.5.sp,
                                                fontWeight = FontWeight.SemiBold,
                                            )
                                        }
                                    }
                                }

                                // 2. Preferences & Space
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(14.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                        .padding(14.dp),
                                ) {
                                    Text("偏好与群空间存储", color = colors.foreground, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                                    SettingToggleRow(
                                        title = "置顶群聊",
                                        subtitle = "固定显示在群聊列表顶部",
                                        checked = settingsData?.pinned ?: false,
                                        onToggle = { updateLocalPref(pinned = it, toastMsg = if (it) "已置顶群聊" else "已取消置顶") },
                                    )
                                    SettingToggleRow(
                                        title = "消息免打扰",
                                        subtitle = "静默接收未读消息",
                                        checked = settingsData?.muted ?: false,
                                        onToggle = { updateLocalPref(muted = it, toastMsg = if (it) "已开启免打扰" else "已恢复提醒") },
                                    )
                                    SettingToggleRow(
                                        title = "智能体导出自动入群空间",
                                        subtitle = "导出 Excel/PDF 后自动加密供下载",
                                        checked = settingsData?.autoUploadExports ?: true,
                                        onToggle = { updateLocalPref(autoUpload = it, toastMsg = if (it) "已开启自动入群空间" else "已关闭自动上传") },
                                    )
                                    Text(
                                        text = "云端 S3：${settingsData?.cloudFiles ?: filesPage.files.size} 个文件 (${formatGroupFileSize(settingsData?.cloudBytes ?: 0L)}) · 主机缓存：${settingsData?.localCacheFiles ?: 0} 个 (${formatGroupFileSize(settingsData?.localCacheBytes ?: 0L)})",
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                    )
                                    Text(
                                        text = "手机下载目录：Downloads/Astmora/",
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                    )
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(10.dp))
                                            .background(colors.muted)
                                            .clickable {
                                                settingsScope.launch {
                                                    GroupChatApi.clearCache(group.id).fold(
                                                        onSuccess = { (cnt, bytes) ->
                                                            Toast.makeText(
                                                                settingsContext,
                                                                if (cnt > 0) "已清理 $cnt 个缓存（释放 ${formatGroupFileSize(bytes)}）" else "主机缓存已是空的",
                                                                Toast.LENGTH_SHORT,
                                                            ).show()
                                                            settingsReload += 1
                                                        },
                                                        onFailure = {
                                                            Toast.makeText(settingsContext, it.message ?: "清理失败", Toast.LENGTH_SHORT).show()
                                                        },
                                                    )
                                                }
                                            }
                                            .padding(vertical = 8.dp),
                                    ) {
                                        Text("清理主机解密缓存（不影响云端）", color = colors.foreground, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                                    }
                                }

                                // 3. E2EE Security
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(14.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                        .padding(14.dp),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Icon(
                                            painter = painterResource(R.drawable.ic_lucide_shield_check),
                                            contentDescription = null,
                                            tint = if (hasKey) colors.statusOnline else if (group.isOpenPublic) colors.brandBright else colors.destructive,
                                            modifier = Modifier.size(16.dp),
                                        )
                                        Text(
                                            text = if (hasKey) {
                                                "AES-256-GCM 端到端加密已就绪"
                                            } else if (group.isOpenPublic) {
                                                "公开社区群（全员免密钥可读）"
                                            } else {
                                                "缺少端到端群密钥"
                                            },
                                            color = colors.foreground,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                    }
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        Box(
                                            contentAlignment = Alignment.Center,
                                            modifier = Modifier
                                                .weight(1f)
                                                .clip(RoundedCornerShape(10.dp))
                                                .background(colors.brand)
                                                .bouncyClickable(pressedScale = 0.96f, onClick = onOpenInvite)
                                                .padding(vertical = 9.dp),
                                        ) {
                                            Text("邀请二维码", color = colors.onBrand, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
                                        }
                                        Box(
                                            contentAlignment = Alignment.Center,
                                            modifier = Modifier
                                                .weight(1f)
                                                .clip(RoundedCornerShape(10.dp))
                                                .background(colors.muted)
                                                .clickable(onClick = onCopyGroupId)
                                                .padding(vertical = 9.dp),
                                        ) {
                                            Text("复制群 ID", color = colors.foreground, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                                        }
                                    }
                                }

                                // 4. Danger Zone
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.destructive.copy(alpha = 0.12f))
                                        .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(12.dp))
                                        .clickable { confirmAction = if (isOwnerRole) "dissolve" else "leave" }
                                        .padding(vertical = 10.dp),
                                ) {
                                    Text(
                                        text = if (isOwnerRole) "解散此群聊" else "退出此群聊",
                                        color = colors.destructive,
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                }
                            }

                            if (confirmAction != null) {
                                val dissolving = confirmAction == "dissolve"
                                AlertDialog(
                                    containerColor = colors.popover,
                                    onDismissRequest = { confirmAction = null },
                                    title = { Text(if (dissolving) "确认解散群聊？" else "确认退出群聊？") },
                                    text = {
                                        Text(
                                            if (dissolving) {
                                                "将永久删除「${group.name}」及云端所有群空间文件，无法恢复。"
                                            } else {
                                                "退出后本主机将移除该群密钥与本地缓存。"
                                            },
                                        )
                                    },
                                    confirmButton = {
                                        TextButton(
                                            onClick = {
                                                confirmAction = null
                                                settingsScope.launch {
                                                    val res = if (dissolving) GroupChatApi.deleteGroup(group.id) else GroupChatApi.leaveGroup(group.id)
                                                    res.fold(
                                                        onSuccess = {
                                                            Toast.makeText(settingsContext, if (dissolving) "已解散群聊" else "已退出群聊", Toast.LENGTH_SHORT).show()
                                                            onGroupRemoved()
                                                        },
                                                        onFailure = {
                                                            Toast.makeText(settingsContext, it.message ?: "操作失败", Toast.LENGTH_SHORT).show()
                                                        },
                                                    )
                                                }
                                            },
                                        ) {
                                            Text(if (dissolving) "永久解散" else "确认退出", color = colors.destructive)
                                        }
                                    },
                                    dismissButton = {
                                        TextButton(onClick = { confirmAction = null }) {
                                            Text("取消")
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }

@Composable
internal fun CreateGroupDialogAndroid(
    onDismiss: () -> Unit,
    onCreated: (GroupItemData) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var name by remember { mutableStateOf("") }
    var desc by remember { mutableStateOf("") }
    var submitting by remember { mutableStateOf(false) }

    AlertDialog(
        containerColor = colors.popover,
        onDismissRequest = onDismiss,
        title = { Text("新建端到端群聊", fontSize = 16.sp) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("创建后将自动在本主机生成 AES-256-GCM 端到端群密钥。", fontSize = 12.sp, color = colors.mutedForeground)
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    if (name.isEmpty()) Text("群名称", color = colors.mutedForeground, fontSize = 13.5.sp)
                    BasicTextField(
                        value = name,
                        onValueChange = { name = it },
                        textStyle = TextStyle(color = colors.foreground, fontSize = 13.5.sp),
                        cursorBrush = SolidColor(colors.foreground),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    if (desc.isEmpty()) Text("群简介（可选）", color = colors.mutedForeground, fontSize = 13.5.sp)
                    BasicTextField(
                        value = desc,
                        onValueChange = { desc = it },
                        textStyle = TextStyle(color = colors.foreground, fontSize = 13.5.sp),
                        cursorBrush = SolidColor(colors.foreground),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = name.isNotBlank() && !submitting,
                onClick = {
                    submitting = true
                    scope.launch {
                        GroupChatApi.createGroup(name, desc, isPublic = false).fold(
                            onSuccess = { grp -> onCreated(grp) },
                            onFailure = {
                                Toast.makeText(context, it.message ?: "创建失败", Toast.LENGTH_SHORT).show()
                            },
                        )
                        submitting = false
                    }
                },
            ) { Text(if (submitting) "创建中…" else "创建") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("取消") }
        },
    )
}

@Composable
internal fun JoinGroupDialogAndroid(
    onDismiss: () -> Unit,
    onJoined: (groupId: String, enteredNow: Boolean) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var uri by remember { mutableStateOf("") }
    var message by remember { mutableStateOf("") }
    var submitting by remember { mutableStateOf(false) }

    fun submitJoin(targetUri: String) {
        val clean = targetUri.trim()
        if (clean.isEmpty() || submitting) return
        submitting = true
        scope.launch {
            GroupChatApi.joinByInvite(clean, message).fold(
                onSuccess = { (gid, enteredNow) ->
                    Toast.makeText(
                        context,
                        if (enteredNow) "已加入群聊" else "已提交入群申请，待群主批准",
                        Toast.LENGTH_SHORT,
                    ).show()
                    onJoined(gid, enteredNow)
                },
                onFailure = {
                    Toast.makeText(context, it.message ?: "加入失败", Toast.LENGTH_SHORT).show()
                },
            )
            submitting = false
        }
    }

    fun handleQrScanned(scanned: String) {
        val clean = scanned.trim()
        uri = clean
        if (clean.startsWith("astmora://group-invite", ignoreCase = true) || clean.startsWith("grp_")) {
            submitJoin(clean)
        } else {
            Toast.makeText(context, "已填入扫码内容，请确认后点击加入", Toast.LENGTH_SHORT).show()
        }
    }

    val launchCameraScan = rememberQrScanner(
        prompt = "扫描电脑或好友的 Astmora 群聊二维码",
        onScanned = ::handleQrScanned,
    )
    val launchAlbumScan = rememberAlbumQrPicker(onScanned = ::handleQrScanned)

    AlertDialog(
        containerColor = colors.popover,
        onDismissRequest = onDismiss,
        title = { Text("加入端到端群聊", fontSize = 16.sp) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("直接扫描群聊邀请二维码（支持相册选图），或粘贴邀请链接 / 群 ID。", fontSize = 12.sp, color = colors.mutedForeground)
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(9.dp))
                            .background(colors.brand)
                            .bouncyClickable(pressedScale = 0.96f) {
                                if (!submitting) launchCameraScan()
                            }
                            .padding(vertical = 9.dp),
                    ) {
                        Text(
                            text = "相机扫码",
                            color = colors.onBrand,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(9.dp))
                            .background(colors.muted)
                            .border(1.dp, colors.border, RoundedCornerShape(9.dp))
                            .clickable(enabled = !submitting) { launchAlbumScan() }
                            .padding(vertical = 9.dp),
                    ) {
                        Text(
                            text = "相册识别",
                            color = colors.foreground,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                }
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 60.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    if (uri.isEmpty()) Text("astmora://group-invite?... 或 grp_...", color = colors.mutedForeground, fontSize = 12.5.sp)
                    BasicTextField(
                        value = uri,
                        onValueChange = { uri = it },
                        textStyle = TextStyle(color = colors.foreground, fontSize = 12.5.sp, fontFamily = FontFamily.Monospace),
                        cursorBrush = SolidColor(colors.foreground),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    if (message.isEmpty()) Text("申请附言（可选）", color = colors.mutedForeground, fontSize = 13.sp)
                    BasicTextField(
                        value = message,
                        onValueChange = { message = it },
                        textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                        cursorBrush = SolidColor(colors.foreground),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = uri.isNotBlank() && !submitting,
                onClick = { submitJoin(uri) },
            ) { Text(if (submitting) "提交中…" else "加入") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("取消") }
        },
    )
}
