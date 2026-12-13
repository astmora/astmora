package ai.astmora.workbench

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.util.LruCache
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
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
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put

internal data class MobileKbDocument(
    val id: String,
    val collectionId: String,
    val title: String,
    val sourcePath: String,
    val abstractText: String,
    val tags: List<String>,
    val starred: Boolean,
    val pinned: Boolean,
    val updatedAt: String,
)

internal data class MobileCoreMemoryItem(
    val id: String,
    val scope: String,
    val kind: String,
    val tier: String,
    val content: String,
    val pinned: Boolean,
    val hitCount: Int,
    val updatedAt: String,
    val tags: List<String>,
)

internal data class MobileMediaAsset(
    val id: String,
    val filename: String,
    val mediaKind: String,
    val mimeType: String,
    val sizeBytes: Long,
    val space: String,
    val width: Int,
    val height: Int,
    val createdAt: String,
)

private object LibraryThumbCache {
    private val cache = object : LruCache<String, Bitmap>(24 * 1024) {
        override fun sizeOf(key: String, value: Bitmap): Int =
            (value.byteCount / 1024).coerceAtLeast(1)
    }

    fun get(key: String): Bitmap? = cache.get(key)
    fun put(key: String, bmp: Bitmap) {
        cache.put(key, bmp)
    }
}

private object MobileLibraryApi {
    private val json = Json { ignoreUnknownKeys = true; isLenient = true }

    private fun parseObj(raw: String): JsonObject =
        runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())

    private fun JsonObject.str(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.bool(key: String): Boolean =
        (this[key] as? JsonPrimitive)?.booleanOrNull ?: false

    private fun JsonObject.intVal(key: String): Int =
        (this[key] as? JsonPrimitive)?.intOrNull ?: 0

    private fun JsonObject.longVal(key: String): Long =
        (this[key] as? JsonPrimitive)?.longOrNull ?: 0L

    private fun JsonObject.strList(key: String): List<String> =
        (this[key] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim()?.takeIf { s -> s.isNotEmpty() } }
            ?: emptyList()

    private fun errMsg(raw: String, fallback: String): String {
        val obj = parseObj(raw)
        return obj.str("error").ifBlank { obj.str("message") }.ifBlank { fallback }
    }

    suspend fun listDocuments(query: String = "", limit: Int = 120): Result<List<MobileKbDocument>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val qs = buildString {
                    append("limit=$limit")
                    if (query.isNotBlank()) append("&q=${Uri.encode(query.trim())}")
                }
                val (status, body) = WorkbenchApi.request("/api/library/kb/documents?$qs")
                if (status !in 200..299) error(errMsg(body, "文档列表读取失败 (HTTP $status)"))
                val arr = (parseObj(body)["documents"] as? JsonArray).orEmpty()
                arr.mapNotNull { el: JsonElement ->
                    val o = el as? JsonObject ?: return@mapNotNull null
                    val id = o.str("id")
                    if (id.isBlank()) return@mapNotNull null
                    MobileKbDocument(
                        id = id,
                        collectionId = o.str("collection_id"),
                        title = o.str("title").ifBlank { o.str("source_path").ifBlank { "未命名文档" } },
                        sourcePath = o.str("source_path"),
                        abstractText = o.str("l0_abstract").ifBlank { o.str("l1_overview") },
                        tags = o.strList("tags"),
                        starred = o.bool("starred"),
                        pinned = o.bool("pinned"),
                        updatedAt = o.str("updated_at"),
                    )
                }
            }
        }

    suspend fun readDocumentRaw(docId: String): Result<String> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request("/api/library/kb/documents/${Uri.encode(docId)}/raw")
                if (status !in 200..299) error(errMsg(body, "读取文档内容失败 (HTTP $status)"))
                parseObj(body).str("raw_content")
            }
        }

    suspend fun saveDocument(
        title: String,
        content: String,
        collectionId: String = "notes",
        sourcePath: String = "",
        starred: Boolean = false,
        pinned: Boolean = false,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val cleanTitle = title.trim().ifBlank { "随手笔记" }
            val payload = buildJsonObject {
                put("collection_id", collectionId.ifBlank { "notes" })
                put("title", cleanTitle)
                put("source_path", sourcePath.ifBlank { "$cleanTitle.md" })
                put("authority", "imported")
                put("content", content)
                put("starred", starred)
                put("pinned", pinned)
            }
            val (status, body) = WorkbenchApi.request("/api/library/kb/documents", "POST", payload)
            if (status !in 200..299) error(errMsg(body, "保存文档失败 (HTTP $status)"))
        }
    }

    suspend fun patchDocumentStarPin(docId: String, starred: Boolean? = null, pinned: Boolean? = null): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    if (starred != null) put("starred", starred)
                    if (pinned != null) put("pinned", pinned)
                }
                val (status, body) = WorkbenchApi.request(
                    "/api/library/kb/documents/${Uri.encode(docId)}",
                    "PATCH",
                    payload,
                )
                if (status !in 200..299) error(errMsg(body, "更新文档状态失败"))
            }
        }

    suspend fun deleteDocument(docId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request("/api/library/kb/documents/${Uri.encode(docId)}", "DELETE")
            if (status !in 200..299) error(errMsg(body, "删除文档失败"))
        }
    }

    suspend fun listMemories(limit: Int = 200): Result<List<MobileCoreMemoryItem>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request("/api/library/core-memory/items?include_historical=false&limit=$limit")
                if (status !in 200..299) error(errMsg(body, "读取 AI 核心记忆失败 (HTTP $status)"))
                val arr = (parseObj(body)["records"] as? JsonArray).orEmpty()
                arr.mapNotNull { el: JsonElement ->
                    val o = el as? JsonObject ?: return@mapNotNull null
                    val id = o.str("id")
                    if (id.isBlank()) return@mapNotNull null
                    MobileCoreMemoryItem(
                        id = id,
                        scope = o.str("scope").ifBlank { "global" },
                        kind = o.str("kind").ifBlank { "fact" },
                        tier = o.str("tier").ifBlank { "hot" },
                        content = o.str("content"),
                        pinned = o.bool("pinned"),
                        hitCount = o.intVal("hit_count"),
                        updatedAt = o.str("updated_at"),
                        tags = o.strList("tags"),
                    )
                }
            }
        }

    suspend fun createMemory(content: String, scope: String = "global", kind: String = "fact", pinned: Boolean = true): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    put("scope", scope)
                    put("kind", kind)
                    put("content", content.trim())
                    put("tier", "hot")
                    put("pinned", pinned)
                }
                val (status, body) = WorkbenchApi.request("/api/library/core-memory/items", "POST", payload)
                if (status !in 200..299) error(errMsg(body, "新增记忆失败"))
            }
        }

    suspend fun togglePinMemory(id: String, pinned: Boolean): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request(
                "/api/library/core-memory/items/${Uri.encode(id)}/pin",
                "POST",
                buildJsonObject { put("pinned", pinned) },
            )
            if (status !in 200..299) error(errMsg(body, "切换置顶失败"))
        }
    }

    suspend fun deleteMemory(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request("/api/library/core-memory/items/${Uri.encode(id)}", "DELETE")
            if (status !in 200..299) error(errMsg(body, "删除记忆失败"))
        }
    }

    suspend fun listMedia(limit: Int = 60): Result<List<MobileMediaAsset>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request("/api/library/media/assets?limit=$limit&include_private=true")
            if (status !in 200..299) error(errMsg(body, "读取媒体素材失败 (HTTP $status)"))
            val arr = (parseObj(body)["assets"] as? JsonArray).orEmpty()
            arr.mapNotNull { el: JsonElement ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.str("id")
                if (id.isBlank()) return@mapNotNull null
                MobileMediaAsset(
                    id = id,
                    filename = o.str("filename").ifBlank { "未命名素材" },
                    mediaKind = o.str("media_kind").ifBlank { "other" },
                    mimeType = o.str("mime_type"),
                    sizeBytes = o.longVal("size_bytes"),
                    space = o.str("space"),
                    width = o.intVal("width"),
                    height = o.intVal("height"),
                    createdAt = o.str("created_at"),
                )
            }
        }
    }

    suspend fun loadMediaBitmap(id: String, full: Boolean = false): Bitmap? = withContext(Dispatchers.IO) {
        val key = if (full) "full:$id" else "sm:$id"
        LibraryThumbCache.get(key)?.let { return@withContext it }
        val path = if (full) {
            "/api/library/media/assets/${Uri.encode(id)}/file"
        } else {
            "/api/library/media/assets/${Uri.encode(id)}/thumb?size=sm"
        }
        val (status, bytes) = WorkbenchApi.rawBytesGet(path)
        if (status !in 200..299 || bytes.isEmpty()) return@withContext null
        val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: return@withContext null
        LibraryThumbCache.put(key, bmp)
        bmp
    }
}

internal enum class LibrarySubTab(val label: String) {
    Docs("文档"),
    Memory("AI 记忆"),
    Media("素材"),
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryMobilePane(
    modifier: Modifier = Modifier,
    onReaderOpenChange: (Boolean) -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val scope = rememberCoroutineScope()

    var subTab by remember { mutableStateOf(LibrarySubTab.Docs) }
    var query by remember { mutableStateOf("") }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    var notice by remember { mutableStateOf("") }

    var docs by remember { mutableStateOf<List<MobileKbDocument>>(emptyList()) }
    var memories by remember { mutableStateOf<List<MobileCoreMemoryItem>>(emptyList()) }
    var media by remember { mutableStateOf<List<MobileMediaAsset>>(emptyList()) }

    var openedDoc by remember { mutableStateOf<MobileKbDocument?>(null) }
    var createDocOpen by remember { mutableStateOf(false) }
    var createMemoryOpen by remember { mutableStateOf(false) }
    var previewMedia by remember { mutableStateOf<MobileMediaAsset?>(null) }

    suspend fun reload(isRefresh: Boolean = false) {
        if (isRefresh) refreshing = true else loading = true
        error = ""
        when (subTab) {
            LibrarySubTab.Docs -> {
                MobileLibraryApi.listDocuments(query).fold(
                    onSuccess = { docs = it },
                    onFailure = { error = it.message ?: "读取文档失败" },
                )
            }
            LibrarySubTab.Memory -> {
                MobileLibraryApi.listMemories().fold(
                    onSuccess = { memories = it },
                    onFailure = { error = it.message ?: "读取记忆失败" },
                )
            }
            LibrarySubTab.Media -> {
                MobileLibraryApi.listMedia().fold(
                    onSuccess = { media = it },
                    onFailure = { error = it.message ?: "读取素材失败" },
                )
            }
        }
        loading = false
        refreshing = false
    }

    LaunchedEffect(subTab, query) {
        if (query.isNotBlank() && subTab == LibrarySubTab.Docs) {
            delay(220)
        }
        reload()
    }

    LaunchedEffect(notice) {
        if (notice.isNotBlank()) {
            delay(2200)
            notice = ""
        }
    }

    BackHandler(enabled = openedDoc != null || previewMedia != null) {
        haptics.tick()
        when {
            previewMedia != null -> previewMedia = null
            openedDoc != null -> openedDoc = null
        }
    }

    LaunchedEffect(openedDoc != null) {
        onReaderOpenChange(openedDoc != null)
    }
    DisposableEffect(Unit) {
        onDispose { onReaderOpenChange(false) }
    }

    Box(modifier = modifier.fillMaxSize()) {
        Column(modifier = Modifier.fillMaxSize()) {
            // Sub-tab pill bar + quick create button
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            ) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.muted.copy(alpha = 0.72f))
                        .padding(3.dp),
                ) {
                    LibrarySubTab.entries.forEach { tab ->
                        val active = tab == subTab
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(30.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .background(if (active) colors.card else Color.Transparent)
                                .border(
                                    width = if (active) 1.dp else 0.dp,
                                    color = if (active) colors.border else Color.Transparent,
                                    shape = RoundedCornerShape(9.dp),
                                )
                                .bouncyClickable(pressedScale = 0.96f) {
                                    haptics.tick()
                                    subTab = tab
                                },
                        ) {
                            Text(
                                text = tab.label,
                                color = if (active) colors.foreground else colors.mutedForeground,
                                fontSize = 12.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                maxLines = 1,
                            )
                        }
                    }
                }
                if (subTab == LibrarySubTab.Docs || subTab == LibrarySubTab.Memory) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .height(34.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.brand)
                            .bouncyClickable(pressedScale = 0.94f) {
                                haptics.tick()
                                if (subTab == LibrarySubTab.Docs) createDocOpen = true else createMemoryOpen = true
                            }
                            .padding(horizontal = 11.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_plus),
                            contentDescription = null,
                            tint = colors.onBrand,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(
                            text = if (subTab == LibrarySubTab.Docs) "新建" else "记一条",
                            color = colors.onBrand,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }

            if (subTab != LibrarySubTab.Media) {
                Box(modifier = Modifier.padding(horizontal = 14.dp, vertical = 2.dp)) {
                    SearchField(
                        value = query,
                        placeholder = if (subTab == LibrarySubTab.Docs) "搜索文档标题、摘要或标签…" else "筛选 AI 记忆内容或作用域…",
                        onValueChange = { query = it },
                    )
                }
            }

            if (notice.isNotBlank()) {
                Text(
                    text = notice,
                    color = colors.brandBright,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 4.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.brand.copy(alpha = 0.12f))
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                )
            }

            PullToRefreshBox(
                isRefreshing = refreshing,
                onRefresh = {
                    haptics.tick()
                    scope.launch { reload(isRefresh = true) }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                when {
                    loading -> LazyColumn(
                        contentPadding = PaddingValues(14.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        item { ShimmerSkeletonRows(count = 5, chatMode = false) }
                    }
                    error.isNotBlank() -> Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(24.dp),
                    ) {
                        Text(text = error, color = colors.destructive, fontSize = 13.sp)
                    }
                    subTab == LibrarySubTab.Docs -> {
                        if (docs.isEmpty()) {
                            Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                                Text(
                                    text = if (query.isBlank()) "暂无知识文档，点右上角「新建」记第一篇笔记。" else "未找到匹配文档。",
                                    color = colors.mutedForeground,
                                    fontSize = 13.sp,
                                )
                            }
                        } else {
                            LazyColumn(
                                modifier = Modifier.fillMaxSize(),
                                contentPadding = PaddingValues(start = 14.dp, top = 6.dp, end = 14.dp, bottom = 24.dp),
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                items(docs, key = { it.id }) { doc ->
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(5.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(14.dp))
                                            .background(colors.card)
                                            .border(
                                                1.dp,
                                                if (doc.pinned) colors.brand.copy(alpha = 0.35f) else colors.border,
                                                RoundedCornerShape(14.dp),
                                            )
                                            .bouncyClickable(pressedScale = 0.985f) {
                                                haptics.tick()
                                                openedDoc = doc
                                            }
                                            .padding(horizontal = 14.dp, vertical = 12.dp),
                                    ) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            Text(
                                                text = doc.title,
                                                color = colors.foreground,
                                                fontSize = 14.5.sp,
                                                fontWeight = FontWeight.Medium,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier.weight(1f),
                                            )
                                            if (doc.pinned) {
                                                Text(
                                                    text = "置顶",
                                                    color = colors.brandBright,
                                                    fontSize = 10.sp,
                                                    fontWeight = FontWeight.Medium,
                                                    modifier = Modifier
                                                        .clip(RoundedCornerShape(999.dp))
                                                        .background(colors.brand.copy(alpha = 0.14f))
                                                        .padding(horizontal = 6.dp, vertical = 1.dp),
                                                )
                                            }
                                            if (doc.starred) {
                                                Text(text = "★", color = colors.statusWarning, fontSize = 12.sp)
                                            }
                                        }
                                        if (doc.abstractText.isNotBlank()) {
                                            Text(
                                                text = doc.abstractText,
                                                color = colors.mutedForeground,
                                                fontSize = 12.5.sp,
                                                lineHeight = 18.sp,
                                                maxLines = 2,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.SpaceBetween,
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            Text(
                                                text = doc.collectionId.ifBlank { "默认集合" },
                                                color = colors.extraMuted,
                                                fontSize = 11.sp,
                                                maxLines = 1,
                                            )
                                            if (doc.updatedAt.isNotBlank()) {
                                                Text(
                                                    text = shortUpdatedAt(doc.updatedAt),
                                                    color = colors.extraMuted,
                                                    fontSize = 11.sp,
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    subTab == LibrarySubTab.Memory -> {
                        val needle = query.trim().lowercase()
                        val filtered = remember(memories, needle) {
                            if (needle.isEmpty()) memories
                            else memories.filter {
                                it.content.lowercase().contains(needle) ||
                                    it.scope.lowercase().contains(needle) ||
                                    it.kind.lowercase().contains(needle)
                            }
                        }
                        if (filtered.isEmpty()) {
                            Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                                Text(
                                    text = if (needle.isEmpty()) "暂无 AI 核心记忆。" else "未找到匹配记忆。",
                                    color = colors.mutedForeground,
                                    fontSize = 13.sp,
                                )
                            }
                        } else {
                            LazyColumn(
                                modifier = Modifier.fillMaxSize(),
                                contentPadding = PaddingValues(start = 14.dp, top = 6.dp, end = 14.dp, bottom = 24.dp),
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                items(filtered, key = { it.id }) { mem ->
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(8.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(14.dp))
                                            .background(colors.card)
                                            .border(
                                                1.dp,
                                                if (mem.pinned) colors.brand.copy(alpha = 0.35f) else colors.border,
                                                RoundedCornerShape(14.dp),
                                            )
                                            .padding(horizontal = 14.dp, vertical = 12.dp),
                                    ) {
                                        SelectionContainer {
                                            Text(
                                                text = mem.content,
                                                color = colors.foreground,
                                                fontSize = 13.5.sp,
                                                lineHeight = 20.sp,
                                            )
                                        }
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            Text(
                                                text = mem.scope,
                                                color = colors.mutedForeground,
                                                fontFamily = FontFamily.Monospace,
                                                fontSize = 10.5.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(6.dp))
                                                    .background(colors.muted)
                                                    .padding(horizontal = 6.dp, vertical = 2.dp),
                                            )
                                            Text(
                                                text = mem.kind,
                                                color = colors.extraMuted,
                                                fontSize = 10.5.sp,
                                            )
                                            Spacer(modifier = Modifier.weight(1f))
                                            Text(
                                                text = if (mem.pinned) "已置顶" else "置顶",
                                                color = if (mem.pinned) colors.brandBright else colors.mutedForeground,
                                                fontSize = 11.5.sp,
                                                fontWeight = FontWeight.Medium,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(6.dp))
                                                    .background(
                                                        if (mem.pinned) colors.brand.copy(alpha = 0.14f) else colors.muted,
                                                    )
                                                    .clickable {
                                                        haptics.tick()
                                                        scope.launch {
                                                            MobileLibraryApi.togglePinMemory(mem.id, !mem.pinned).onSuccess {
                                                                reload()
                                                            }
                                                        }
                                                    }
                                                    .padding(horizontal = 8.dp, vertical = 3.dp),
                                            )
                                            Text(
                                                text = "复制",
                                                color = colors.mutedForeground,
                                                fontSize = 11.5.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(6.dp))
                                                    .background(colors.muted)
                                                    .clickable {
                                                        haptics.tick()
                                                        copyText(mem.content)
                                                        notice = "已复制记忆内容"
                                                    }
                                                    .padding(horizontal = 8.dp, vertical = 3.dp),
                                            )
                                            Text(
                                                text = "删除",
                                                color = colors.destructive,
                                                fontSize = 11.5.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(6.dp))
                                                    .background(colors.destructive.copy(alpha = 0.10f))
                                                    .clickable {
                                                        haptics.reject()
                                                        scope.launch {
                                                            MobileLibraryApi.deleteMemory(mem.id).onSuccess {
                                                                notice = "已删除该条记忆"
                                                                reload()
                                                            }
                                                        }
                                                    }
                                                    .padding(horizontal = 8.dp, vertical = 3.dp),
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                    subTab == LibrarySubTab.Media -> {
                        if (media.isEmpty()) {
                            Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                                Text("暂无媒体素材。", color = colors.mutedForeground, fontSize = 13.sp)
                            }
                        } else {
                            LazyVerticalGrid(
                                columns = GridCells.Fixed(3),
                                contentPadding = PaddingValues(12.dp),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxSize(),
                            ) {
                                items(media, key = { it.id }) { asset ->
                                    LibraryMediaTile(
                                        asset = asset,
                                        onClick = {
                                            haptics.tick()
                                            previewMedia = asset
                                        },
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        openedDoc?.let { doc ->
            LibraryDocumentReaderOverlay(
                doc = doc,
                onClose = { openedDoc = null },
                onChanged = {
                    scope.launch { reload() }
                },
            )
        }

        previewMedia?.let { asset ->
            LibraryMediaPreviewDialog(
                asset = asset,
                onDismiss = { previewMedia = null },
            )
        }

        if (createDocOpen) {
            CreateLibraryDocDialog(
                onDismiss = { createDocOpen = false },
                onCreated = {
                    createDocOpen = false
                    notice = "文档已保存到资料库"
                    scope.launch { reload() }
                },
            )
        }

        if (createMemoryOpen) {
            CreateLibraryMemoryDialog(
                onDismiss = { createMemoryOpen = false },
                onCreated = {
                    createMemoryOpen = false
                    notice = "已写入 AI 核心记忆"
                    scope.launch { reload() }
                },
            )
        }
    }
}

@Composable
private fun LibraryMediaTile(
    asset: MobileMediaAsset,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var bmp by remember(asset.id) { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(asset.id) {
        if (asset.mediaKind == "image" || asset.mediaKind == "video") {
            bmp = MobileLibraryApi.loadMediaBitmap(asset.id, full = false)
        }
    }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .fillMaxWidth()
            .aspectRatio(1f)
            .clip(RoundedCornerShape(12.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .clickable(onClick = onClick),
    ) {
        val loaded = bmp
        if (loaded != null) {
            Image(
                bitmap = loaded.asImageBitmap(),
                contentDescription = asset.filename,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier.padding(8.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_file_text),
                    contentDescription = null,
                    tint = colors.mutedForeground,
                    modifier = Modifier.size(20.dp),
                )
                Text(
                    text = asset.filename,
                    color = colors.mutedForeground,
                    fontSize = 10.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Box(
            modifier = Modifier
                .align(Alignment.BottomStart)
                .fillMaxWidth()
                .background(Color.Black.copy(alpha = 0.45f))
                .padding(horizontal = 6.dp, vertical = 3.dp),
        ) {
            Text(
                text = asset.filename,
                color = Color.White,
                fontSize = 9.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun LibraryDocumentReaderOverlay(
    doc: MobileKbDocument,
    onClose: () -> Unit,
    onChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val scope = rememberCoroutineScope()

    var loading by remember(doc.id) { mutableStateOf(true) }
    var editing by remember(doc.id) { mutableStateOf(false) }
    var saving by remember(doc.id) { mutableStateOf(false) }
    var content by remember(doc.id) { mutableStateOf("") }
    var draft by remember(doc.id) { mutableStateOf("") }
    var starred by remember(doc.id) { mutableStateOf(doc.starred) }
    var error by remember(doc.id) { mutableStateOf("") }

    LaunchedEffect(doc.id) {
        loading = true
        MobileLibraryApi.readDocumentRaw(doc.id).fold(
            onSuccess = {
                content = it
                draft = it
            },
            onFailure = { error = it.message ?: "读取文档失败" },
        )
        loading = false
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.chat)
            .statusBarsPadding()
            .navigationBarsPadding(),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .background(colors.card)
                .border(0.5.dp, colors.border)
                .padding(horizontal = 10.dp, vertical = 10.dp),
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .background(colors.muted)
                    .clickable {
                        haptics.tick()
                        onClose()
                    },
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_chevron_left),
                    contentDescription = "返回",
                    tint = colors.foreground,
                    modifier = Modifier.size(18.dp),
                )
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = doc.title,
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = doc.collectionId.ifBlank { "资料库" },
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    maxLines = 1,
                )
            }
            Text(
                text = if (starred) "★" else "☆",
                color = if (starred) colors.statusWarning else colors.mutedForeground,
                fontSize = 17.sp,
                modifier = Modifier
                    .clip(CircleShape)
                    .clickable {
                        haptics.tick()
                        val next = !starred
                        starred = next
                        scope.launch {
                            MobileLibraryApi.patchDocumentStarPin(doc.id, starred = next)
                            onChanged()
                        }
                    }
                    .padding(6.dp),
            )
            if (!editing) {
                Text(
                    text = "复制",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .clickable {
                            haptics.tick()
                            copyText(content)
                        }
                        .padding(horizontal = 9.dp, vertical = 5.dp),
                )
                Text(
                    text = "编辑",
                    color = colors.onBrand,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand)
                        .clickable {
                            haptics.tick()
                            draft = content
                            editing = true
                        }
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                )
            } else {
                Text(
                    text = "取消",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .clickable(enabled = !saving) { editing = false }
                        .padding(horizontal = 9.dp, vertical = 5.dp),
                )
                Text(
                    text = if (saving) "保存中…" else "保存",
                    color = colors.onBrand,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand)
                        .clickable(enabled = !saving) {
                            haptics.tap()
                            scope.launch {
                                saving = true
                                MobileLibraryApi.saveDocument(
                                    title = doc.title,
                                    content = draft,
                                    collectionId = doc.collectionId.ifBlank { "notes" },
                                    sourcePath = doc.sourcePath,
                                    starred = starred,
                                    pinned = doc.pinned,
                                ).fold(
                                    onSuccess = {
                                        content = draft
                                        editing = false
                                        onChanged()
                                    },
                                    onFailure = { error = it.message ?: "保存失败" },
                                )
                                saving = false
                            }
                        }
                        .padding(horizontal = 10.dp, vertical = 5.dp),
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
                    .background(colors.destructive.copy(alpha = 0.1f))
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            )
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
            when {
                loading -> Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                    CircularProgressIndicator(color = colors.brandBright, strokeWidth = 2.dp)
                }
                editing -> BasicTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    textStyle = TextStyle(
                        color = colors.foreground,
                        fontSize = 14.5.sp,
                        lineHeight = 23.sp,
                        fontFamily = FontFamily.Monospace,
                    ),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(16.dp),
                )
                else -> Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                ) {
                    SelectionContainer {
                        MarkdownText(
                            text = content.ifBlank { "*（空文档）*" },
                            color = colors.foreground,
                            roomy = true,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun LibraryMediaPreviewDialog(
    asset: MobileMediaAsset,
    onDismiss: () -> Unit,
) {
    var bmp by remember(asset.id) { mutableStateOf<Bitmap?>(null) }
    var loading by remember(asset.id) { mutableStateOf(true) }
    LaunchedEffect(asset.id) {
        loading = true
        bmp = MobileLibraryApi.loadMediaBitmap(asset.id, full = true)
            ?: MobileLibraryApi.loadMediaBitmap(asset.id, full = false)
        loading = false
    }
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black.copy(alpha = 0.94f))
                .clickable(onClick = onDismiss),
        ) {
            val loaded = bmp
            when {
                loading -> CircularProgressIndicator(
                    color = Color.White,
                    modifier = Modifier.align(Alignment.Center),
                )
                loaded != null -> Image(
                    bitmap = loaded.asImageBitmap(),
                    contentDescription = asset.filename,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(12.dp),
                )
                else -> Text(
                    text = "${asset.filename}\n(${asset.mimeType.ifBlank { asset.mediaKind }})",
                    color = Color.White,
                    fontSize = 14.sp,
                    modifier = Modifier.align(Alignment.Center),
                )
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .statusBarsPadding()
                    .padding(horizontal = 16.dp, vertical = 12.dp),
            ) {
                Text(
                    text = asset.filename,
                    color = Color.White,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Spacer(modifier = Modifier.width(12.dp))
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.16f))
                        .clickable(onClick = onDismiss),
                ) {
                    Icon(
                        imageVector = Icons.Filled.Close,
                        contentDescription = "关闭",
                        tint = Color.White,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun CreateLibraryDocDialog(
    onDismiss: () -> Unit,
    onCreated: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var title by remember { mutableStateOf("") }
    var body by remember { mutableStateOf("") }
    var saving by remember { mutableStateOf(false) }
    var err by remember { mutableStateOf("") }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = colors.popover,
        titleContentColor = colors.popoverForeground,
        textContentColor = colors.popoverForeground,
        shape = RoundedCornerShape(20.dp),
        title = { Text("新建 Markdown 文档", fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                BasicTextField(
                    value = title,
                    onValueChange = { title = it },
                    singleLine = true,
                    textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.background)
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(10.dp))
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    decorationBox = { inner ->
                        if (title.isEmpty()) Text("标题（如：项目复盘笔记）", color = colors.mutedForeground, fontSize = 13.5.sp)
                        inner()
                    },
                )
                BasicTextField(
                    value = body,
                    onValueChange = { body = it },
                    textStyle = TextStyle(color = colors.foreground, fontSize = 13.5.sp, lineHeight = 20.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 120.dp, max = 220.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.background)
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(10.dp))
                        .padding(12.dp),
                    decorationBox = { inner ->
                        if (body.isEmpty()) Text("支持 Markdown 正文内容…", color = colors.mutedForeground, fontSize = 13.sp)
                        inner()
                    },
                )
                if (err.isNotBlank()) {
                    Text(err, color = colors.destructive, fontSize = 12.sp)
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = !saving && (title.isNotBlank() || body.isNotBlank()),
                onClick = {
                    scope.launch {
                        saving = true
                        err = ""
                        MobileLibraryApi.saveDocument(title = title, content = body).fold(
                            onSuccess = { onCreated() },
                            onFailure = { err = it.message ?: "保存失败" },
                        )
                        saving = false
                    }
                },
            ) {
                Text(if (saving) "保存中…" else "保存文档", color = colors.brandBright, fontWeight = FontWeight.SemiBold)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("取消", color = colors.mutedForeground) }
        },
    )
}

@Composable
private fun CreateLibraryMemoryDialog(
    onDismiss: () -> Unit,
    onCreated: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var content by remember { mutableStateOf("") }
    var saving by remember { mutableStateOf(false) }
    var err by remember { mutableStateOf("") }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = colors.popover,
        titleContentColor = colors.popoverForeground,
        textContentColor = colors.popoverForeground,
        shape = RoundedCornerShape(20.dp),
        title = { Text("新增 AI 核心记忆", fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("写入后将置顶进热记忆，所有智能体对话会自动参考。", color = colors.mutedForeground, fontSize = 12.sp)
                BasicTextField(
                    value = content,
                    onValueChange = { content = it },
                    textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp, lineHeight = 20.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 96.dp, max = 180.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.background)
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(10.dp))
                        .padding(12.dp),
                    decorationBox = { inner ->
                        if (content.isEmpty()) Text("例如：部署生产前必须先验证 /health 接口…", color = colors.mutedForeground, fontSize = 13.sp)
                        inner()
                    },
                )
                if (err.isNotBlank()) {
                    Text(err, color = colors.destructive, fontSize = 12.sp)
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = !saving && content.isNotBlank(),
                onClick = {
                    scope.launch {
                        saving = true
                        err = ""
                        MobileLibraryApi.createMemory(content = content).fold(
                            onSuccess = { onCreated() },
                            onFailure = { err = it.message ?: "保存失败" },
                        )
                        saving = false
                    }
                },
            ) {
                Text(if (saving) "写入中…" else "写入记忆", color = colors.brandBright, fontWeight = FontWeight.SemiBold)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("取消", color = colors.mutedForeground) }
        },
    )
}
