package ai.astmora.workbench

import android.content.Intent
import android.provider.OpenableColumns
import androidx.core.content.FileProvider
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.layout.ContentScale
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
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun FilesScreen(
    agents: List<AgentSummary>,
    initialPath: String = "",
    onClearInitialPath: () -> Unit = {},
    onAskAgentAboutFile: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var currentPath by remember { mutableStateOf("") }
    var currentClient by remember { mutableStateOf("") }
    var clients by remember { mutableStateOf<List<WorkClient>>(emptyList()) }
    var listing by remember { mutableStateOf<WorkspaceFileListing?>(null) }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var uploading by remember { mutableStateOf(false) }
    var uploadNotice by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }
    var query by remember { mutableStateOf("") }
    var openedFile by remember { mutableStateOf<WorkspaceFileEntry?>(null) }
    var clientMenuOpen by remember { mutableStateOf(false) }
    var filesTopMode by remember { mutableIntStateOf(0) } // 0 = 工作区文件, 1 = 资料库与记忆
    var libraryReaderOpen by remember { mutableStateOf(false) }

    suspend fun loadDir(targetPath: String, search: String, targetClient: String, isRefresh: Boolean = false) {
        if (isRefresh) refreshing = true else if (listing == null) loading = true
        error = ""
        WorkbenchApi.listWorkspaceFiles(targetPath, search, targetClient).fold(
            onSuccess = {
                listing = it
                error = ""
            },
            onFailure = { err ->
                error = err.message ?: "目录没有读到"
            },
        )
        loading = false
        refreshing = false
    }

    val fileUploadPicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        uploading = true
        uploadNotice = ""
        scope.launch {
            val readResult = withContext(Dispatchers.IO) {
                runCatching {
                    var displayName = "upload-${System.currentTimeMillis()}"
                    context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                        if (c.moveToFirst()) {
                            val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                            if (idx >= 0) {
                                val candidate = c.getString(idx)
                                if (!candidate.isNullOrBlank()) displayName = candidate
                            }
                        }
                    }
                    val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                        ?: error("无法读取选中的文件")
                    displayName to bytes
                }
            }
            readResult.fold(
                onSuccess = { (name, bytes) ->
                    WorkbenchApi.uploadWorkspaceFile(currentPath, name, bytes, client = currentClient).fold(
                        onSuccess = { saved ->
                            uploadNotice = "已上传 $saved"
                            loadDir(currentPath, query.trim(), currentClient, isRefresh = true)
                        },
                        onFailure = { err ->
                            error = err.message ?: "文件上传失败"
                        },
                    )
                },
                onFailure = { err ->
                    error = err.message ?: "读取本地文件失败"
                },
            )
            uploading = false
        }
    }

    LaunchedEffect(uploadNotice) {
        if (uploadNotice.isNotBlank()) {
            delay(2600)
            uploadNotice = ""
        }
    }

    LaunchedEffect(initialPath) {
        if (initialPath.isNotBlank()) {
            val clean = initialPath.trim().trimStart('/')
            val name = clean.substringAfterLast('/')
            openedFile = WorkspaceFileEntry(
                name = name,
                path = clean,
                kind = "file",
                size = 0L,
                modifiedAt = "",
                revision = "",
            )
            currentPath = clean.substringBeforeLast('/', "")
            onClearInitialPath()
        }
    }

    LaunchedEffect(currentClient) {
        WorkbenchApi.clients().fold(
            onSuccess = { clients = it.filter { c -> isSelectableWorkClient(c) } },
            onFailure = { },
        )
    }

    LaunchedEffect(currentPath, query, currentClient) {
        loadDir(currentPath, query.trim(), currentClient)
    }

    BackHandler(enabled = filesTopMode == 0 && (openedFile != null || currentPath.isNotBlank())) {
        haptics.tick()
        if (openedFile != null) {
            openedFile = null
        } else {
            currentPath = currentPath.substringBeforeLast('/', "")
        }
    }

    val onlineClients = clients.filter { it.online }
    val activeClientLabel = if (currentClient.isBlank()) {
        "工作台"
    } else {
        onlineClients.firstOrNull { it.id == currentClient }?.name?.ifBlank { currentClient } ?: currentClient
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        Column(modifier = Modifier.fillMaxSize()) {
            if (!(filesTopMode == 1 && libraryReaderOpen)) {
            PhoneBar(
                largeTitle = true,
                title = if (filesTopMode == 0) "文件" else "资料库",
                subtitle = if (filesTopMode == 1) {
                    "知识文档 · 核心记忆 · 媒体库"
                } else if (currentPath.isBlank()) {
                    "$activeClientLabel · 共 ${listing?.total ?: 0} 项"
                } else {
                    "$activeClientLabel / $currentPath"
                },
                actions = {
                    if (filesTopMode == 0) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (onlineClients.isNotEmpty() || currentClient.isNotBlank()) {
                            Box {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                    modifier = Modifier
                                        .height(34.dp)
                                        .clip(RoundedCornerShape(999.dp))
                                        .background(colors.muted.copy(alpha = 0.78f))
                                        .bouncyClickable(pressedScale = 0.94f) {
                                            haptics.tick()
                                            clientMenuOpen = true
                                        }
                                        .padding(horizontal = 11.dp),
                                ) {
                                    Text(
                                        text = activeClientLabel,
                                        color = colors.foreground,
                                        fontSize = 12.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                    )
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_chevron_down),
                                        contentDescription = null,
                                        tint = colors.mutedForeground,
                                        modifier = Modifier.size(13.dp),
                                    )
                                }
                                WorkbenchDropdownMenu(
                                    expanded = clientMenuOpen,
                                    onDismiss = { clientMenuOpen = false },
                                ) {
                                    ThemedMenuItem(
                                        label = "工作台 (服务端)",
                                        selected = currentClient.isBlank(),
                                        brand = true,
                                        onClick = {
                                            haptics.tick()
                                            clientMenuOpen = false
                                            currentClient = ""
                                            currentPath = ""
                                            openedFile = null
                                        },
                                    )
                                    onlineClients.forEach { dev ->
                                        ThemedMenuItem(
                                            label = dev.name.ifBlank { dev.id },
                                            selected = currentClient == dev.id,
                                            brand = true,
                                            onClick = {
                                                haptics.tick()
                                                clientMenuOpen = false
                                                currentClient = dev.id
                                                currentPath = ""
                                                openedFile = null
                                            },
                                        )
                                    }
                                }
                            }
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .height(34.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.brand)
                                .bouncyClickable(enabled = !uploading, pressedScale = 0.93f) {
                                    haptics.tick()
                                    fileUploadPicker.launch(arrayOf("*/*"))
                                }
                                .padding(horizontal = 12.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_plus),
                                contentDescription = "上传文件",
                                tint = colors.onBrand,
                                modifier = Modifier.size(14.dp),
                            )
                            Text(
                                text = if (uploading) "上传中…" else "上传",
                                color = colors.onBrand,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                    }
                },
            )
            // Top mode switcher: 工作区文件 | 资料库与记忆
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 6.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.muted.copy(alpha = 0.72f))
                    .padding(3.dp),
                horizontalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                listOf("工作区文件", "资料库与记忆").forEachIndexed { idx, label ->
                    val selected = filesTopMode == idx
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(34.dp)
                            .then(
                                if (selected) {
                                    Modifier.shadow(1.5.dp, RoundedCornerShape(9.5.dp), ambientColor = Color.Black.copy(alpha = 0.08f))
                                } else {
                                    Modifier
                                },
                            )
                            .clip(RoundedCornerShape(9.5.dp))
                            .background(if (selected) colors.card else Color.Transparent)
                            .bouncyClickable(pressedScale = 0.96f) {
                                if (filesTopMode != idx) {
                                    haptics.tick()
                                    filesTopMode = idx
                                }
                            },
                    ) {
                        Text(
                            text = label,
                            color = if (selected) colors.foreground else colors.mutedForeground,
                            fontSize = 13.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
            }
            }
            if (filesTopMode == 1) {
                LibraryMobilePane(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    onReaderOpenChange = { libraryReaderOpen = it },
                )
            } else {
            AnimatedVisibility(visible = uploadNotice.isNotBlank()) {
                Text(
                    text = uploadNotice,
                    color = colors.statusOnline,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.statusOnline.copy(alpha = 0.10f))
                        .padding(horizontal = 14.dp, vertical = 6.dp),
                )
            }

            // Breadcrumb bar
            val segments = currentPath.split('/').filter { it.isNotBlank() }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 14.dp, vertical = 4.dp),
            ) {
                BreadcrumbPill(
                    label = "根目录",
                    active = segments.isEmpty(),
                    onClick = {
                        haptics.tick()
                        currentPath = ""
                    },
                )
                segments.forEachIndexed { idx, seg ->
                    Text("/", color = colors.extraMuted, fontSize = 12.sp)
                    val target = segments.take(idx + 1).joinToString("/")
                    BreadcrumbPill(
                        label = seg,
                        active = idx == segments.lastIndex,
                        onClick = {
                            haptics.tick()
                            currentPath = target
                        },
                    )
                }
            }

            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            ) {
                SearchField(
                    value = query,
                    onValueChange = { query = it },
                    placeholder = "搜索文件名或路径",
                    bordered = true,
                    modifier = Modifier.fillMaxWidth(),
                )
            }

            PullToRefreshBox(
                isRefreshing = refreshing,
                onRefresh = {
                    haptics.tick()
                    scope.launch { loadDir(currentPath, query.trim(), currentClient, isRefresh = true) }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                val items = listing?.items.orEmpty()
                val sortedItems = items.sortedWith(
                    compareBy<WorkspaceFileEntry> { it.kind != "directory" }
                        .thenBy { it.name.lowercase(Locale.ROOT) },
                )
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(start = 14.dp, top = 4.dp, end = 14.dp, bottom = 24.dp),
                    verticalArrangement = Arrangement.Top,
                ) {
                    if (currentPath.isNotBlank()) {
                        item(key = "parent-dir") {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(bottom = 10.dp)
                                    .clip(RoundedCornerShape(14.dp))
                                    .background(colors.card)
                                    .border(0.75.dp, colors.border.copy(alpha = 0.65f), RoundedCornerShape(14.dp))
                                    .bouncyClickable(pressedScale = 0.985f) {
                                        haptics.tick()
                                        currentPath = currentPath.substringBeforeLast('/', "")
                                    }
                                    .padding(horizontal = 14.dp, vertical = 12.dp),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_chevron_left),
                                    contentDescription = null,
                                    tint = colors.mutedForeground,
                                    modifier = Modifier.size(16.dp),
                                )
                                Text(
                                    text = "返回上一级",
                                    color = colors.mutedForeground,
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        }
                    }
                    when {
                        loading && items.isEmpty() -> item(key = "files-skeleton") {
                            ShimmerSkeletonRows(count = 6, chatMode = false)
                        }
                        error.isNotBlank() && items.isEmpty() -> item(key = "files-error") {
                            EmptyText(error, colors.destructive)
                        }
                        sortedItems.isEmpty() -> item(key = "files-empty") {
                            EmptyText(
                                if (query.isNotBlank()) "没有匹配的文件。" else "这个目录是空的。",
                                colors.mutedForeground,
                            )
                        }
                        else -> {
                            itemsIndexed(sortedItems, key = { _, item -> item.path }) { idx, entry ->
                                val isDir = entry.kind == "directory"
                                val ext = if (isDir) "" else entry.name.substringAfterLast('.', "").lowercase(Locale.ROOT)
                                val isFirst = idx == 0
                                val isLast = idx == sortedItems.lastIndex
                                val rowShape = when {
                                    isFirst && isLast -> RoundedCornerShape(16.dp)
                                    isFirst -> RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp)
                                    isLast -> RoundedCornerShape(bottomStart = 16.dp, bottomEnd = 16.dp)
                                    else -> RectangleShape
                                }
                                Column(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .animateItem()
                                        .clip(rowShape)
                                        .background(colors.card),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .bouncyClickable(pressedScale = 0.99f) {
                                                haptics.tick()
                                                if (isDir) {
                                                    query = ""
                                                    currentPath = entry.path
                                                } else {
                                                    openedFile = entry
                                                }
                                            }
                                            .padding(horizontal = 14.dp, vertical = 11.dp),
                                    ) {
                                        Box(
                                            contentAlignment = Alignment.Center,
                                            modifier = Modifier
                                                .size(36.dp)
                                                .clip(RoundedCornerShape(10.dp))
                                                .background(if (isDir) colors.brand.copy(alpha = 0.14f) else colors.muted.copy(alpha = 0.85f)),
                                        ) {
                                            if (isDir) {
                                                Icon(
                                                    painter = painterResource(R.drawable.ic_lucide_folder),
                                                    contentDescription = null,
                                                    tint = colors.brandBright,
                                                    modifier = Modifier.size(18.dp),
                                                )
                                            } else {
                                                val tag = ext.take(4).uppercase(Locale.ROOT).ifBlank { "FILE" }
                                                Text(
                                                    text = tag,
                                                    color = fileExtensionTint(ext, colors),
                                                    fontFamily = FontFamily.Monospace,
                                                    fontSize = 9.5.sp,
                                                    fontWeight = FontWeight.SemiBold,
                                                    maxLines = 1,
                                                )
                                            }
                                        }
                                        Column(modifier = Modifier.weight(1f)) {
                                            Text(
                                                text = entry.name,
                                                color = colors.foreground,
                                                fontSize = 14.5.sp,
                                                fontWeight = if (isDir) FontWeight.Medium else FontWeight.Normal,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            val meta = if (isDir) {
                                                "文件夹"
                                            } else {
                                                listOf(
                                                    formatWorkspaceBytes(entry.size),
                                                    shortUpdatedAt(entry.modifiedAt),
                                                ).filter { it.isNotBlank() }.joinToString(" · ")
                                            }
                                            if (meta.isNotBlank()) {
                                                Text(
                                                    text = meta,
                                                    color = colors.mutedForeground,
                                                    fontSize = 12.sp,
                                                    modifier = Modifier.padding(top = 2.dp),
                                                )
                                            }
                                        }
                                        Icon(
                                            painter = painterResource(R.drawable.ic_lucide_chevron_right),
                                            contentDescription = null,
                                            tint = colors.extraMuted.copy(alpha = 0.7f),
                                            modifier = Modifier.size(15.dp),
                                        )
                                    }
                                    if (!isLast) {
                                        WorkbenchInsetDivider(startIndent = 62.dp)
                                    }
                                }
                            }
                        }
                    }
                }
            }
            }
        }

        AnimatedVisibility(
            visible = openedFile != null,
            enter = slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { it },
            exit = slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { it },
            modifier = Modifier.fillMaxSize(),
        ) {
            openedFile?.let { fileEntry ->
                WorkspaceFileViewer(
                    entry = fileEntry,
                    client = currentClient,
                    agents = agents,
                    onBack = {
                        haptics.tick()
                        openedFile = null
                    },
                    onFileMutated = {
                        scope.launch { loadDir(currentPath, query.trim(), currentClient, isRefresh = true) }
                    },
                    onAskAgent = { agentId, message ->
                        openedFile = null
                        onAskAgentAboutFile(agentId, message)
                    },
                )
            }
        }
    }
}

@Composable
private fun BreadcrumbPill(
    label: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Text(
        text = label,
        color = if (active) colors.foreground else colors.mutedForeground,
        fontSize = 12.sp,
        fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
        modifier = Modifier
            .clip(RoundedCornerShape(6.dp))
            .background(if (active) colors.muted else Color.Transparent)
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 4.dp),
    )
}

@Composable
private fun WorkspaceFileViewer(
    entry: WorkspaceFileEntry,
    client: String,
    agents: List<AgentSummary>,
    onBack: () -> Unit,
    onFileMutated: () -> Unit = {},
    onAskAgent: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val darkTheme = colors.background.luminance() <= 0.5f
    var loading by remember(entry.path, client) { mutableStateOf(true) }
    var error by remember(entry.path, client) { mutableStateOf("") }
    var statusMessage by remember(entry.path, client) { mutableStateOf("") }
    var preview by remember(entry.path, client) { mutableStateOf<WorkspaceFilePreview?>(null) }
    var copied by remember { mutableStateOf(false) }
    var editing by remember(entry.path, client) { mutableStateOf(false) }
    var editDraft by remember(entry.path, client) { mutableStateOf("") }
    var saving by remember(entry.path, client) { mutableStateOf(false) }
    var confirmTrash by remember(entry.path, client) { mutableStateOf(false) }
    var trashing by remember(entry.path, client) { mutableStateOf(false) }
    var softWrap by remember(entry.path) { mutableStateOf(true) }
    var renderMarkdown by remember(entry.path) {
        val ext = entry.name.substringAfterLast('.', "").lowercase(Locale.ROOT)
        mutableStateOf(ext == "md" || ext == "mdx")
    }
    var sendMenuOpen by remember { mutableStateOf(false) }
    var lightboxBitmap by remember { mutableStateOf<android.graphics.Bitmap?>(null) }

    fun shareCurrentFile() {
        haptics.tick()
        when (val p = preview) {
            is WorkspaceFilePreview.Text -> {
                val intent = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_SUBJECT, entry.name)
                    putExtra(Intent.EXTRA_TEXT, p.content.take(100_000))
                }
                runCatching {
                    context.startActivity(Intent.createChooser(intent, "分享 ${entry.name}"))
                }.onFailure { error = "无法打开系统分享" }
            }
            is WorkspaceFilePreview.Image -> {
                scope.launch {
                    val uriResult = withContext(Dispatchers.IO) {
                        runCatching {
                            val dir = File(context.cacheDir, "shared").apply { mkdirs() }
                            val safeName = entry.name.replace(Regex("[^A-Za-z0-9._-]"), "_").ifBlank { "image.png" }
                            val outFile = File(dir, safeName)
                            outFile.writeBytes(p.bytes)
                            FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", outFile)
                        }
                    }
                    uriResult.fold(
                        onSuccess = { uri ->
                            val ext = entry.name.substringAfterLast('.', "").lowercase(Locale.ROOT)
                            val mime = when (ext) {
                                "png" -> "image/png"
                                "webp" -> "image/webp"
                                "gif" -> "image/gif"
                                else -> "image/jpeg"
                            }
                            val intent = Intent(Intent.ACTION_SEND).apply {
                                type = mime
                                putExtra(Intent.EXTRA_STREAM, uri)
                                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            }
                            runCatching {
                                context.startActivity(Intent.createChooser(intent, "导出图片 ${entry.name}"))
                            }.onFailure { error = "无法打开系统分享" }
                        },
                        onFailure = { error = it.message ?: "导出文件失败" },
                    )
                }
            }
            else -> Unit
        }
    }

    LaunchedEffect(entry.path, client) {
        loading = true
        error = ""
        WorkbenchApi.previewWorkspaceFile(entry.path, client).fold(
            onSuccess = {
                preview = it
                if (it is WorkspaceFilePreview.Text) editDraft = it.content
            },
            onFailure = { error = it.message ?: "预览没有读到" },
        )
        loading = false
    }

    LaunchedEffect(copied) {
        if (copied) {
            delay(1400)
            copied = false
        }
    }

    LaunchedEffect(statusMessage) {
        if (statusMessage.isNotBlank()) {
            delay(2400)
            statusMessage = ""
        }
    }

    val ext = entry.name.substringAfterLast('.', "").lowercase(Locale.ROOT)
    val isMarkdown = ext == "md" || ext == "mdx"
    val textPreview = preview as? WorkspaceFilePreview.Text
    val canEdit = textPreview != null && textPreview.writable

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            bottomBorder = editing || (textPreview == null && preview !is WorkspaceFilePreview.Image),
            navigation = {
                IconButton(tint = colors.foreground, onClick = onBack) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回文件列表",
                        tint = colors.foreground,
                        modifier = Modifier.size(19.dp),
                    )
                }
            },
            title = entry.name,
            subtitle = entry.path,
            actions = {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (editing) {
                        TextButton(label = "取消", enabled = !saving) {
                            editing = false
                            editDraft = textPreview?.content.orEmpty()
                        }
                        SmallButton(label = if (saving) "保存中…" else "保存", enabled = !saving) {
                            haptics.tick()
                            saving = true
                            error = ""
                            scope.launch {
                                WorkbenchApi.saveWorkspaceTextFile(
                                    path = entry.path,
                                    content = editDraft,
                                    expectedRevision = textPreview?.revision.orEmpty(),
                                    client = client,
                                ).fold(
                                    onSuccess = { nextRev ->
                                        preview = WorkspaceFilePreview.Text(
                                            content = editDraft,
                                            revision = nextRev.ifBlank { textPreview?.revision.orEmpty() },
                                            writable = true,
                                        )
                                        editing = false
                                        statusMessage = "已保存"
                                        onFileMutated()
                                    },
                                    onFailure = { err ->
                                        error = err.message ?: "保存失败"
                                    },
                                )
                                saving = false
                            }
                        }
                    } else if (agents.isNotEmpty()) {
                        Box {
                            SmallButton(label = "问助理", enabled = true) {
                                haptics.tick()
                                sendMenuOpen = true
                            }
                            WorkbenchDropdownMenu(
                                expanded = sendMenuOpen,
                                onDismiss = { sendMenuOpen = false },
                            ) {
                                sortAgents(agents).forEach { agent ->
                                    ThemedMenuItem(
                                        label = displayName(agent),
                                        onClick = {
                                            haptics.tick()
                                            sendMenuOpen = false
                                            onAskAgent(agent.id, "请查看工作区文件 `${entry.path}`：\n")
                                        },
                                    )
                                }
                            }
                        }
                    }
                }
            },
        )

        if (!editing && (textPreview != null || preview is WorkspaceFilePreview.Image)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.background)
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 12.dp, vertical = 6.dp),
            ) {
                if (isMarkdown && textPreview != null) {
                    SmallButton(
                        label = if (renderMarkdown) "源码" else "排版",
                        enabled = true,
                    ) {
                        haptics.tick()
                        renderMarkdown = !renderMarkdown
                    }
                }
                if (textPreview != null && (!isMarkdown || !renderMarkdown)) {
                    TextButton(
                        label = if (softWrap) "换行" else "横向",
                        onClick = {
                            haptics.tick()
                            softWrap = !softWrap
                        },
                    )
                }
                if (canEdit) {
                    SmallButton(label = "编辑", enabled = true) {
                        haptics.tick()
                        editDraft = textPreview!!.content
                        editing = true
                        confirmTrash = false
                    }
                }
                if (textPreview != null) {
                    TextButton(
                        label = if (copied) "已复制" else "复制",
                        onClick = {
                            haptics.tick()
                            copyText(textPreview.content)
                            copied = true
                        },
                    )
                }
                if (preview is WorkspaceFilePreview.Text || preview is WorkspaceFilePreview.Image) {
                    TextButton(
                        label = "分享",
                        onClick = ::shareCurrentFile,
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(if (confirmTrash) colors.destructive.copy(alpha = 0.16f) else colors.muted)
                        .clickable {
                            haptics.tick()
                            confirmTrash = !confirmTrash
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_trash_2),
                        contentDescription = "移入回收站",
                        tint = if (confirmTrash) colors.destructive else colors.mutedForeground,
                        modifier = Modifier.size(14.dp),
                    )
                }
            }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border),
            )
        }

        AnimatedVisibility(visible = confirmTrash) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.destructive.copy(alpha = 0.12f))
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            ) {
                Text(
                    text = "确认将此文件移入回收站 (.trash)？",
                    color = colors.destructive,
                    fontSize = 12.sp,
                    modifier = Modifier.weight(1f),
                )
                TextButton("取消", enabled = !trashing) { confirmTrash = false }
                Text(
                    text = if (trashing) "处理中…" else "移入回收站",
                    color = colors.onBrand,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier
                        .clip(RoundedCornerShape(7.dp))
                        .background(colors.destructive)
                        .clickable(enabled = !trashing) {
                            trashing = true
                            scope.launch {
                                WorkbenchApi.trashWorkspaceFile(
                                    path = entry.path,
                                    expectedRevision = textPreview?.revision.orEmpty(),
                                    client = client,
                                ).fold(
                                    onSuccess = {
                                        trashing = false
                                        onFileMutated()
                                        onBack()
                                    },
                                    onFailure = { err ->
                                        trashing = false
                                        confirmTrash = false
                                        error = err.message ?: "移入回收站失败"
                                    },
                                )
                            }
                        }
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                )
            }
        }

        AnimatedVisibility(visible = statusMessage.isNotBlank()) {
            Text(
                text = statusMessage,
                color = colors.statusOnline,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.statusOnline.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            )
        }

        if (error.isNotBlank() && preview != null) {
            Text(
                text = error,
                color = colors.destructive,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.destructive.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            )
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
            when {
                loading -> Column(modifier = Modifier.padding(14.dp)) {
                    ShimmerSkeletonRows(count = 6, chatMode = false)
                }
                error.isNotBlank() && preview == null -> EmptyText(error, colors.destructive)
                preview is WorkspaceFilePreview.Unsupported -> EmptyText(
                    (preview as WorkspaceFilePreview.Unsupported).message,
                    colors.mutedForeground,
                )
                preview is WorkspaceFilePreview.Image -> {
                    val bmp = remember(preview) {
                        decodeChatBitmap((preview as WorkspaceFilePreview.Image).bytes)
                    }
                    if (bmp == null) {
                        EmptyText("图片解码失败", colors.destructive)
                    } else {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .fillMaxSize()
                                .padding(16.dp),
                        ) {
                            Image(
                                bitmap = bmp.asImageBitmap(),
                                contentDescription = entry.name,
                                contentScale = ContentScale.Fit,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                    .clickable { lightboxBitmap = bmp },
                            )
                        }
                    }
                }
                preview is WorkspaceFilePreview.Text && editing -> {
                    BasicTextField(
                        value = editDraft,
                        onValueChange = { editDraft = it },
                        textStyle = TextStyle(
                            color = colors.foreground,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 12.5.sp,
                            lineHeight = 19.sp,
                        ),
                        cursorBrush = SolidColor(colors.brandBright),
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(12.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.codeBg)
                            .border(1.dp, colors.brandBright.copy(alpha = 0.5f), RoundedCornerShape(10.dp))
                            .verticalScroll(rememberScrollState())
                            .padding(12.dp),
                    )
                }
                preview is WorkspaceFilePreview.Text -> {
                    val text = (preview as WorkspaceFilePreview.Text).content
                    if (isMarkdown && renderMarkdown) {
                        Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(16.dp),
                        ) {
                            SelectionContainer {
                                MarkdownText(
                                    text = text.take(80_000),
                                    color = colors.foreground,
                                    roomy = true,
                                )
                            }
                        }
                    } else {
                        val trimmed = text.take(120_000)
                        val lines = remember(trimmed) { trimmed.lines() }
                        val highlighted = remember(trimmed, ext, darkTheme) {
                            if (trimmed.length <= 45_000) {
                                highlightCodeSyntax(trimmed, language = ext, dark = darkTheme)
                            } else {
                                null
                            }
                        }
                        val lineNumbers = remember(lines.size) {
                            (1..lines.size).joinToString("\n")
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(12.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(colors.codeBg)
                                .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                .padding(12.dp),
                        ) {
                            Text(
                                text = lineNumbers,
                                color = colors.extraMuted,
                                fontFamily = FontFamily.Monospace,
                                fontSize = 11.5.sp,
                                lineHeight = 18.sp,
                                modifier = Modifier.padding(end = 12.dp),
                            )
                            Box(
                                modifier = Modifier
                                    .weight(1f)
                                    .then(
                                        if (softWrap) Modifier else Modifier.horizontalScroll(rememberScrollState()),
                                    ),
                            ) {
                                SelectionContainer {
                                    if (highlighted != null) {
                                        Text(
                                            text = highlighted,
                                            color = colors.foreground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 12.sp,
                                            lineHeight = 18.sp,
                                        )
                                    } else {
                                        Text(
                                            text = trimmed,
                                            color = colors.foreground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 12.sp,
                                            lineHeight = 18.sp,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    lightboxBitmap?.let { bmp ->
        ImageLightboxDialog(
            bitmap = bmp.asImageBitmap(),
            alt = entry.name,
            onDismiss = { lightboxBitmap = null },
        )
    }
}



private fun fileExtensionTint(ext: String, colors: WorkbenchColors): Color = when (ext) {
    "kt", "kts", "java", "rs", "ts", "tsx", "js", "jsx", "py", "go" -> colors.brandBright
    "json", "yaml", "yml", "toml", "xml" -> colors.statusRunning
    "md", "mdx", "txt" -> colors.foreground
    else -> colors.mutedForeground
}

private fun formatWorkspaceBytes(size: Long): String = when {
    size <= 0L -> ""
    size < 1024L -> "$size B"
    size < 1024L * 1024L -> "${size / 1024L} KB"
    else -> String.format(Locale.US, "%.1f MB", size / (1024f * 1024f))
}

