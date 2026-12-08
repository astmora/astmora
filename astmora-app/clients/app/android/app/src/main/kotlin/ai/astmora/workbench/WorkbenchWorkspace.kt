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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Brush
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
    var spinCount by remember { mutableIntStateOf(0) }
    val refreshAngle by animateFloatAsState(
        targetValue = spinCount * 360f,
        animationSpec = tween(durationMillis = 560),
        label = "files-refresh-spin",
    )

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

    BackHandler(enabled = openedFile != null || currentPath.isNotBlank()) {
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
            PhoneBar(
                title = "文件",
                subtitle = if (currentPath.isBlank()) {
                    "$activeClientLabel · 共 ${listing?.total ?: 0} 项"
                } else {
                    "$activeClientLabel / $currentPath"
                },
                actions = {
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
                                        .height(30.dp)
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.muted)
                                        .border(1.dp, colors.borderAccent, RoundedCornerShape(8.dp))
                                        .bouncyClickable(pressedScale = 0.94f) {
                                            haptics.tick()
                                            clientMenuOpen = true
                                        }
                                        .padding(horizontal = 9.dp),
                                ) {
                                    Text(
                                        text = activeClientLabel,
                                        color = colors.foreground,
                                        fontSize = 12.sp,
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
                                .height(30.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.brand)
                                .bouncyClickable(enabled = !uploading, pressedScale = 0.93f) {
                                    haptics.tick()
                                    fileUploadPicker.launch(arrayOf("*/*"))
                                }
                                .padding(horizontal = 9.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_plus),
                                contentDescription = "上传文件",
                                tint = colors.onBrand,
                                modifier = Modifier.size(13.dp),
                            )
                            Text(
                                text = if (uploading) "上传中…" else "上传",
                                color = colors.onBrand,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .background(colors.muted.copy(alpha = 0.72f))
                                .bouncyClickable(enabled = !refreshing, pressedScale = 0.90f) {
                                    haptics.tick()
                                    spinCount += 1
                                    scope.launch { loadDir(currentPath, query.trim(), currentClient, isRefresh = true) }
                                },
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                                contentDescription = "刷新文件列表",
                                tint = if (refreshing) colors.brandBright else colors.foreground,
                                modifier = Modifier
                                    .size(16.dp)
                                    .graphicsLayer { rotationZ = refreshAngle },
                            )
                        }
                    }
                },
            )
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
                    spinCount += 1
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
                    contentPadding = PaddingValues(start = 12.dp, top = 4.dp, end = 12.dp, bottom = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (currentPath.isNotBlank()) {
                        item(key = "parent-dir") {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(colors.card)
                                    .border(1.dp, colors.border.copy(alpha = 0.7f), RoundedCornerShape(12.dp))
                                    .bouncyClickable(pressedScale = 0.985f) {
                                        haptics.tick()
                                        currentPath = currentPath.substringBeforeLast('/', "")
                                    }
                                    .padding(horizontal = 12.dp, vertical = 11.dp),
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
                                    fontSize = 13.5.sp,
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
                            itemsIndexed(sortedItems, key = { _, item -> item.path }) { _, entry ->
                                val isDir = entry.kind == "directory"
                                val ext = if (isDir) "" else entry.name.substringAfterLast('.', "").lowercase(Locale.ROOT)
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .animateItem()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border.copy(alpha = 0.7f), RoundedCornerShape(12.dp))
                                        .bouncyClickable(pressedScale = 0.985f) {
                                            haptics.tick()
                                            if (isDir) {
                                                query = ""
                                                currentPath = entry.path
                                            } else {
                                                openedFile = entry
                                            }
                                        }
                                        .padding(horizontal = 12.dp, vertical = 11.dp),
                                ) {
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .size(34.dp)
                                            .clip(RoundedCornerShape(9.dp))
                                            .background(if (isDir) colors.brand.copy(alpha = 0.14f) else colors.muted),
                                    ) {
                                        if (isDir) {
                                            Icon(
                                                painter = painterResource(R.drawable.ic_lucide_folder),
                                                contentDescription = null,
                                                tint = colors.brandBright,
                                                modifier = Modifier.size(17.dp),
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
                                            fontSize = 14.sp,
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
                                                fontSize = 11.5.sp,
                                                modifier = Modifier.padding(top = 2.dp),
                                            )
                                        }
                                    }
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_chevron_right),
                                        contentDescription = null,
                                        tint = colors.extraMuted,
                                        modifier = Modifier.size(15.dp),
                                    )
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

internal enum class IssueViewFilter(val label: String) {
    Queue("待分派"),
    Handling("处理中·含待验收"),
    Closed("已收口"),
    All("全部"),
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun IssuesScreen(
    agents: List<AgentSummary>,
    onSendIssueToAgent: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var issues by remember { mutableStateOf<List<WorkIssueItem>>(emptyList()) }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf(IssueViewFilter.Queue) }
    var kindFilter by remember { mutableStateOf("") }
    var projectFilter by remember { mutableStateOf("") }
    var query by remember { mutableStateOf("") }
    var selectedIssueId by remember { mutableStateOf<Int?>(null) }
    var createOpen by remember { mutableStateOf(false) }
    var spinCount by remember { mutableIntStateOf(0) }
    val refreshAngle by animateFloatAsState(
        targetValue = spinCount * 360f,
        animationSpec = tween(durationMillis = 560),
        label = "issues-refresh-spin",
    )

    suspend fun reload(isRefresh: Boolean = false) {
        if (isRefresh) refreshing = true else if (issues.isEmpty()) loading = true
        WorkbenchApi.listWorkIssues(limit = 150).fold(
            onSuccess = {
                issues = it
                error = ""
            },
            onFailure = {
                error = it.message ?: "问题看板没有读到"
            },
        )
        loading = false
        refreshing = false
    }

    LaunchedEffect(Unit) { reload() }

    BackHandler(enabled = selectedIssueId != null) {
        haptics.tick()
        selectedIssueId = null
    }

    // Activity 级兜底：组合树异常时 Compose 自己的 BackHandler 可能已经失效
    DisposableEffect(selectedIssueId) {
        WorkbenchCrashLog.detailOpen = selectedIssueId != null
        WorkbenchBackRegistry.onBack = if (selectedIssueId != null) {
            {
                selectedIssueId = null
                Unit
            }
        } else {
            null
        }
        onDispose {
            WorkbenchBackRegistry.onBack = null
            WorkbenchCrashLog.detailOpen = false
        }
    }

    val distinctProjects = remember(issues) {
        issues.map { it.project.trim() }.filter { it.isNotBlank() }.distinct().sorted()
    }
    // 展示名归一化：`projects/astmora` 与 `astmora` 必须合并成同一个胶囊（工单 #4 / P1）
    val projectChips = remember(issues) { issueProjectChips(issues) }
    val kindChips = remember(issues) { issueKindChips(issues) }

    val needle = query.trim().lowercase(Locale.getDefault())
    // 计数与列表必须同源：先套用种类/项目/搜索，再按状态分桶（工单 #4 / P1）
    val board = issueBoardSnapshot(
        issues = issues,
        statusFilter = filter,
        kindFilter = kindFilter,
        projectFilter = projectFilter,
        needle = needle,
    )
    val openCount = board.openCount
    val handlingCount = board.handlingCount
    val closedCount = board.closedCount
    val allCount = board.allCount
    val visible = board.visible

    AnimatedContent(
        targetState = selectedIssueId,
        transitionSpec = {
            if (targetState != null) {
                (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeIn(tween(180))) togetherWith
                    (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeOut(tween(140)))
            } else {
                (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeIn(tween(180))) togetherWith
                    (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeOut(tween(140)))
            }
        },
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
        label = "issues-nav",
    ) { activeIssueId ->
        if (activeIssueId != null) {
            val safeMode = remember(activeIssueId) { WorkbenchCrashLog.shouldEnterDetailSafeMode() }
            if (safeMode) {
                WorkIssueDetailFallback(
                    throwable = remember(activeIssueId) {
                        IllegalStateException(WorkbenchCrashLog.latestSummary(3))
                    },
                    onBack = {
                        haptics.tick()
                        WorkbenchCrashLog.clearRecent()
                        selectedIssueId = null
                    },
                )
            } else {
                WorkIssueDetailScreen(
                    issueId = activeIssueId,
                    agents = agents,
                    onBack = {
                        haptics.tick()
                        selectedIssueId = null
                    },
                    onUpdated = { updated ->
                        issues = issues.map { if (it.id == updated.id) updated else it }
                    },
                    onSendToAgent = { agentId, prompt ->
                        selectedIssueId = null
                        onSendIssueToAgent(agentId, prompt)
                    },
                )
            }
        } else {
            Column(modifier = Modifier.fillMaxSize()) {
                PhoneBar(
                    title = "问题",
                    subtitle = "需求、缺陷与优化看板",
                    actions = {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(4.dp),
                                modifier = Modifier
                                    .height(30.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.brand)
                                    .bouncyClickable(pressedScale = 0.93f) {
                                        haptics.tick()
                                        createOpen = true
                                    }
                                    .padding(horizontal = 10.dp),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_plus),
                                    contentDescription = null,
                                    tint = colors.onBrand,
                                    modifier = Modifier.size(13.dp),
                                )
                                Text(
                                    text = "新建",
                                    color = colors.onBrand,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(34.dp)
                                    .clip(RoundedCornerShape(9.dp))
                                    .background(colors.muted.copy(alpha = 0.72f))
                                    .bouncyClickable(enabled = !refreshing, pressedScale = 0.90f) {
                                        haptics.tick()
                                        spinCount += 1
                                        scope.launch { reload(isRefresh = true) }
                                    },
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                                    contentDescription = "刷新问题看板",
                                    tint = if (refreshing) colors.brandBright else colors.foreground,
                                    modifier = Modifier
                                        .size(16.dp)
                                        .graphicsLayer { rotationZ = refreshAngle },
                                )
                            }
                        }
                    },
                )
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 6.dp),
                ) {
                    SearchField(
                        value = query,
                        onValueChange = { query = it },
                        placeholder = "搜索标题、编号或项目",
                        bordered = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 14.dp, vertical = 6.dp),
                ) {
                    AnimatedFilterChip(
                        label = IssueViewFilter.Queue.label,
                        count = openCount,
                        selected = filter == IssueViewFilter.Queue,
                        highlightDot = if (openCount > 0) colors.statusOnline else null,
                    ) { filter = IssueViewFilter.Queue }
                    AnimatedFilterChip(
                        label = IssueViewFilter.Handling.label,
                        count = handlingCount,
                        selected = filter == IssueViewFilter.Handling,
                        highlightDot = if (handlingCount > 0) colors.statusRunning else null,
                    ) { filter = IssueViewFilter.Handling }
                    AnimatedFilterChip(
                        label = IssueViewFilter.Closed.label,
                        count = closedCount,
                        selected = filter == IssueViewFilter.Closed,
                    ) { filter = IssueViewFilter.Closed }
                    AnimatedFilterChip(
                        label = IssueViewFilter.All.label,
                        count = allCount,
                        selected = filter == IssueViewFilter.All,
                    ) { filter = IssueViewFilter.All }
                }
                Box(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState())
                            .padding(start = 14.dp, end = 14.dp, bottom = 6.dp),
                    ) {
                        AnimatedFilterChip(
                            label = "全部类型",
                            selected = kindFilter.isBlank(),
                        ) { kindFilter = "" }
                        kindChips.forEach { chip ->
                            AnimatedFilterChip(
                                label = chip.label,
                                selected = kindFilter == chip.key,
                            ) { kindFilter = if (kindFilter == chip.key) "" else chip.key }
                        }
                        if (projectChips.size > 1) {
                            projectChips.forEach { chip ->
                                AnimatedFilterChip(
                                    label = chip.label,
                                    selected = projectFilter == chip.key,
                                ) {
                                    projectFilter = if (projectFilter == chip.key) "" else chip.key
                                }
                            }
                        }
                    }
                    // 横向溢出提示：右侧渐隐，避免胶囊被裁切却没有任何可滚动信号（工单 #4 / P1）
                    Box(
                        modifier = Modifier
                            .align(Alignment.CenterEnd)
                            .width(28.dp)
                            .height(34.dp)
                            .background(
                                Brush.horizontalGradient(
                                    listOf(Color.Transparent, colors.background),
                                ),
                            ),
                    )
                }

                PullToRefreshBox(
                    isRefreshing = refreshing,
                    onRefresh = {
                        haptics.tick()
                        spinCount += 1
                        scope.launch { reload(isRefresh = true) }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                ) {
                    LazyColumn(
                        modifier = Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(start = 12.dp, top = 4.dp, end = 12.dp, bottom = 24.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        when {
                            loading && issues.isEmpty() -> item(key = "issues-skeleton") {
                                ShimmerSkeletonRows(count = 5, chatMode = false)
                            }
                            error.isNotBlank() && issues.isEmpty() -> item(key = "issues-error") {
                                EmptyText(error, colors.destructive)
                            }
                            visible.isEmpty() -> item(key = "issues-empty") {
                                EmptyText("这个分类下暂时没有问题。", colors.mutedForeground)
                            }
                            else -> {
                                itemsIndexed(visible, key = { _, item -> item.id }) { _, item ->
                                    IssueRowCard(
                                        item = item,
                                        onClick = {
                                            haptics.tick()
                                            selectedIssueId = item.id
                                        },
                                        modifier = Modifier.animateItem(),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (createOpen) {
        NewWorkIssueDialog(
            defaultProject = projectFilter.ifBlank { distinctProjects.firstOrNull().orEmpty() }.ifBlank { "projects/astmora" },
            projectOptions = distinctProjects,
            onDismiss = { createOpen = false },
            onCreated = { created ->
                issues = listOf(created) + issues
                createOpen = false
                selectedIssueId = created.id
            },
        )
    }
}

@Composable
private fun IssueRowCard(
    item: WorkIssueItem,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val kindColor = when (item.kind) {
        "problem" -> colors.destructive
        "optimization" -> colors.statusRunning
        else -> colors.mutedForeground
    }
    val statusColor = when (item.status) {
        "handling" -> colors.statusRunning
        "open" -> colors.statusOnline
        else -> colors.mutedForeground
    }
    val projectShort = item.project.removePrefix("projects/").ifBlank { "" }

    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
            .bouncyClickable(pressedScale = 0.985f, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(
                text = "#${item.id}",
                color = colors.extraMuted,
                fontFamily = FontFamily.Monospace,
                fontSize = 11.5.sp,
            )
            Text(
                text = issueKindLabel(item.kind),
                color = kindColor,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier
                    .clip(RoundedCornerShape(5.dp))
                    .background(kindColor.copy(alpha = 0.12f))
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            )
            Text(
                text = issueStatusLabel(item.status),
                color = statusColor,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier
                    .clip(RoundedCornerShape(5.dp))
                    .background(statusColor.copy(alpha = 0.12f))
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            )
            Spacer(modifier = Modifier.weight(1f))
            if (item.createdAt.isNotBlank()) {
                Text(
                    text = shortUpdatedAt(item.createdAt),
                    color = colors.extraMuted,
                    fontSize = 11.sp,
                )
            }
        }
        Text(
            text = item.title,
            color = colors.foreground,
            fontSize = 14.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (projectShort.isNotBlank() || item.handler.isNotBlank()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (projectShort.isNotBlank()) {
                    Text(
                        text = projectShort,
                        color = colors.mutedForeground,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 11.sp,
                        maxLines = 1,
                        modifier = Modifier
                            .clip(RoundedCornerShape(5.dp))
                            .background(colors.muted)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
                if (item.handler.isNotBlank()) {
                    Text(
                        text = "跟进：${item.handler}",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun WorkIssueDetailScreen(
    issueId: Int,
    agents: List<AgentSummary>,
    onBack: () -> Unit,
    onUpdated: (WorkIssueItem) -> Unit,
    onSendToAgent: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var detail by remember(issueId) { mutableStateOf<WorkIssueDetail?>(null) }
    var loading by remember(issueId) { mutableStateOf(true) }
    var mutating by remember(issueId) { mutableStateOf(false) }
    var error by remember(issueId) { mutableStateOf("") }
    var agentMenuOpen by remember { mutableStateOf(false) }
    var editOpen by remember(issueId) { mutableStateOf(false) }
    var relationMode by remember(issueId) { mutableStateOf("") }
    var relationTargetId by remember(issueId) { mutableStateOf("") }
    var notice by remember(issueId) { mutableStateOf("") }

    suspend fun reloadDetail() {
        WorkbenchApi.readWorkIssue(issueId).fold(
            onSuccess = {
                detail = it
                onUpdated(it.item)
                error = ""
            },
            onFailure = { error = it.message ?: "问题详情没有读到" },
        )
    }

    LaunchedEffect(issueId) {
        loading = true
        reloadDetail()
        loading = false
    }

    val item = detail?.item
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            bottomBorder = true,
            navigation = {
                IconButton(tint = colors.foreground, onClick = onBack) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回问题列表",
                        tint = colors.foreground,
                        modifier = Modifier.size(19.dp),
                    )
                }
            },
            title = "问题 #$issueId",
            subtitle = item?.project?.removePrefix("projects/")?.ifBlank { "工作台" } ?: "",
            actions = {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (item != null) {
                        SmallButton(label = "编辑", enabled = !mutating) {
                            haptics.tick()
                            editOpen = true
                        }
                    }
                    if (item != null && agents.isNotEmpty()) {
                        Box {
                            SmallButton(label = "交由助理", enabled = true) {
                                haptics.tick()
                                agentMenuOpen = true
                            }
                            WorkbenchDropdownMenu(
                                expanded = agentMenuOpen,
                                onDismiss = { agentMenuOpen = false },
                            ) {
                                sortAgents(agents).forEach { agent ->
                                    ThemedMenuItem(
                                        label = displayName(agent),
                                        onClick = {
                                            haptics.tick()
                                            agentMenuOpen = false
                                            val msg = buildString {
                                                append("请帮我跟进问题 #${item.id}（${issueKindLabel(item.kind)}）：${item.title}")
                                                if (item.detail.isNotBlank()) {
                                                    append("\n\n详情：\n").append(item.detail)
                                                }
                                            }
                                            onSendToAgent(agent.id, msg)
                                        },
                                    )
                                }
                            }
                        }
                    }
                }
            },
        )

        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .verticalScroll(rememberScrollState())
                .padding(14.dp),
        ) {
            if (error.isNotBlank() && item != null) {
                Text(error, color = colors.destructive, fontSize = 12.sp)
            }
            if (notice.isNotBlank()) {
                Text(notice, color = colors.statusOnline, fontSize = 12.5.sp)
            }
            when {
                loading && item == null -> ShimmerSkeletonRows(count = 4, chatMode = false)
                error.isNotBlank() && item == null -> EmptyText(error, colors.destructive)
                item != null -> {
                    CardShell {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier.padding(14.dp),
                        ) {
                            Text(
                                text = item.title,
                                color = colors.foreground,
                                fontSize = 16.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                lineHeight = 23.sp,
                            )
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                MetaPill(issueKindLabel(item.kind))
                                MetaPill(issueStatusLabel(item.status))
                                if (item.handler.isNotBlank()) MetaPill("跟进：${item.handler}")
                                if (item.source.isNotBlank()) MetaPill("来源：${if (item.source == "user") "你" else item.source}")
                                item.blockedBy?.let { MetaPill("被 #$it 阻挡") }
                                item.duplicateOf?.let { MetaPill("与 #$it 重复") }
                            }
                            // Quick status transition strip
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .horizontalScroll(rememberScrollState()),
                            ) {
                                listOf(
                                    "open" to "待分派",
                                    "handling" to "处理中",
                                    "done" to "已收口",
                                    "dismissed" to "已放下",
                                ).forEach { (st, label) ->
                                    AnimatedFilterChip(
                                        label = label,
                                        selected = item.status == st,
                                    ) {
                                        if (mutating || item.status == st) return@AnimatedFilterChip
                                        haptics.tick()
                                        mutating = true
                                        scope.launch {
                                            WorkbenchApi.reviseWorkIssue(
                                                id = item.id,
                                                title = item.title,
                                                detail = item.detail,
                                                kind = item.kind,
                                                project = item.project,
                                                handler = item.handler,
                                                status = st,
                                            ).fold(
                                                onSuccess = { reloadDetail() },
                                                onFailure = { err -> error = err.message ?: "状态更新失败" },
                                            )
                                            mutating = false
                                        }
                                    }
                                }
                            }
                            if (item.detail.isNotBlank()) {
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .height(1.dp)
                                        .background(colors.border.copy(alpha = 0.6f)),
                                )
                                SelectionContainer {
                                    SafeMarkdownText(
                                        text = item.detail,
                                        color = colors.foreground,
                                        roomy = true,
                                    )
                                }
                            }
                            if (item.note.isNotBlank()) {
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.muted)
                                        .padding(10.dp),
                                ) {
                                    Text(
                                        text = "备注：${item.note}",
                                        color = colors.foreground,
                                        fontSize = 13.sp,
                                        lineHeight = 19.sp,
                                    )
                                }
                            }
                        }
                    }

                    // Relation actions card (duplicate / block / unblock)
                    CardShell {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.padding(14.dp),
                        ) {
                            Text(
                                text = "关联与依赖",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.horizontalScroll(rememberScrollState()),
                            ) {
                                SmallButton(
                                    label = if (relationMode == "block") "取消阻塞标记" else "标记被阻塞",
                                    enabled = !mutating,
                                ) {
                                    relationMode = if (relationMode == "block") "" else "block"
                                    relationTargetId = ""
                                }
                                SmallButton(
                                    label = if (relationMode == "duplicate") "取消重复标记" else "标记重复单",
                                    enabled = !mutating,
                                ) {
                                    relationMode = if (relationMode == "duplicate") "" else "duplicate"
                                    relationTargetId = ""
                                }
                                if (item.blockedBy != null) {
                                    SmallButton(label = "解除阻塞", enabled = !mutating) {
                                        haptics.tick()
                                        mutating = true
                                        scope.launch {
                                            WorkbenchApi.relateWorkIssue(item.id, "unblock").fold(
                                                onSuccess = { reloadDetail() },
                                                onFailure = { err -> error = err.message ?: "解除阻塞失败" },
                                            )
                                            mutating = false
                                        }
                                    }
                                }
                            }
                            if (relationMode.isNotBlank()) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    BasicTextField(
                                        value = relationTargetId,
                                        onValueChange = { relationTargetId = it.filter(Char::isDigit).take(6) },
                                        singleLine = true,
                                        textStyle = TextStyle(
                                            color = colors.foreground,
                                            fontSize = 13.sp,
                                            fontFamily = FontFamily.Monospace,
                                        ),
                                        cursorBrush = SolidColor(colors.brandBright),
                                        modifier = Modifier
                                            .weight(1f)
                                            .height(36.dp)
                                            .clip(RoundedCornerShape(8.dp))
                                            .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                                            .padding(horizontal = 10.dp, vertical = 8.dp),
                                        decorationBox = { inner ->
                                            Box {
                                                if (relationTargetId.isBlank()) {
                                                    Text(
                                                        text = if (relationMode == "block") "输入阻塞问题编号（如 12）" else "输入重复目标编号（如 12）",
                                                        color = colors.mutedForeground,
                                                        fontSize = 12.sp,
                                                    )
                                                }
                                                inner()
                                            }
                                        },
                                    )
                                    val parsedTarget = relationTargetId.toIntOrNull()
                                    SmallButton(label = "确认", enabled = !mutating && parsedTarget != null && parsedTarget > 0) {
                                        val tid = parsedTarget ?: return@SmallButton
                                        haptics.tick()
                                        mutating = true
                                        val mode = relationMode
                                        scope.launch {
                                            WorkbenchApi.relateWorkIssue(item.id, mode, tid).fold(
                                                onSuccess = {
                                                    relationMode = ""
                                                    relationTargetId = ""
                                                    // 明确告诉用户这条被放到哪儿去了（工单 #4 / P1）
                                                    notice = when (mode) {
                                                        "duplicate" -> "已标记为重复单，这条已归入「已收口」，可在「全部」里找到。"
                                                        "block" -> "已标记为被阻塞，这条已归入「已收口」，可在「全部」里找到。"
                                                        else -> "关联已更新。"
                                                    }
                                                    reloadDetail()
                                                },
                                                onFailure = { err -> error = err.message ?: "关联失败" },
                                            )
                                            mutating = false
                                        }
                                    }
                                }
                            }
                        }
                    }

                    val events = detail?.events.orEmpty()
                    if (events.isNotEmpty()) {
                        CardShell {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.padding(14.dp),
                            ) {
                                Text(
                                    text = "流转记录",
                                    color = colors.mutedForeground,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                events.forEach { ev ->
                                    Row(
                                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        modifier = Modifier.fillMaxWidth(),
                                    ) {
                                        Box(
                                            modifier = Modifier
                                                .size(6.dp)
                                                .clip(CircleShape)
                                                .background(colors.brandBright),
                                        )
                                        Text(
                                            text = issueEventSummary(ev),
                                            color = colors.foreground,
                                            fontSize = 12.5.sp,
                                            modifier = Modifier.weight(1f),
                                        )
                                        if (ev.createdAt.isNotBlank()) {
                                            Text(
                                                text = shortUpdatedAt(ev.createdAt),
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
            }
        }
    }

    if (editOpen && item != null) {
        EditWorkIssueDialog(
            item = item,
            agents = agents,
            onDismiss = { editOpen = false },
            onSaved = {
                editOpen = false
                scope.launch { reloadDetail() }
            },
        )
    }
}

@Composable
private fun EditWorkIssueDialog(
    item: WorkIssueItem,
    agents: List<AgentSummary>,
    onDismiss: () -> Unit,
    onSaved: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var kind by remember(item.id) { mutableStateOf(item.kind.ifBlank { "problem" }) }
    var status by remember(item.id) { mutableStateOf(item.status.ifBlank { "open" }) }
    var title by remember(item.id) { mutableStateOf(item.title) }
    var detail by remember(item.id) { mutableStateOf(item.detail) }
    var project by remember(item.id) { mutableStateOf(item.project) }
    var handler by remember(item.id) { mutableStateOf(item.handler) }
    var note by remember(item.id) { mutableStateOf(item.note) }
    var saving by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .padding(horizontal = 18.dp)
                .widthIn(max = 440.dp)
                .fillMaxWidth()
                .heightIn(max = 660.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(colors.background)
                .border(1.dp, colors.border, RoundedCornerShape(16.dp))
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            Text(
                text = "编辑问题 #${item.id}",
                color = colors.foreground,
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.horizontalScroll(rememberScrollState()),
            ) {
                // 种类选项必须覆盖库里真实存在的值（bug / feature 等），否则保存即静默丢数据（工单 #4 / P2）
                (listOf("problem", "requirement", "optimization", "bug", "feature") + item.kind)
                    .map { it.trim() }
                    .filter { it.isNotBlank() }
                    .distinct()
                    .forEach { id ->
                        AnimatedFilterChip(label = issueKindLabel(id), selected = kind == id) { kind = id }
                    }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.horizontalScroll(rememberScrollState()),
            ) {
                (listOf("open", "handling", "done", "dismissed") + item.status)
                    .map { it.trim() }
                    .filter { it.isNotBlank() }
                    .distinct()
                    .forEach { id ->
                        AnimatedFilterChip(label = issueStatusLabel(id), selected = status == id) { status = id }
                    }
            }
            BasicTextField(
                value = title,
                onValueChange = { title = it },
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(40.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(horizontal = 12.dp, vertical = 10.dp),
            )
            BasicTextField(
                value = detail,
                onValueChange = { detail = it },
                textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp, lineHeight = 19.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 76.dp, max = 140.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(10.dp),
                decorationBox = { inner ->
                    Box {
                        if (detail.isBlank()) Text("详细说明", color = colors.mutedForeground, fontSize = 12.5.sp)
                        inner()
                    }
                },
            )
            BasicTextField(
                value = project,
                onValueChange = { project = it },
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp, fontFamily = FontFamily.Monospace),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(38.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(horizontal = 10.dp, vertical = 9.dp),
                decorationBox = { inner ->
                    Box {
                        if (project.isBlank()) Text("项目路径（如 projects/astmora）", color = colors.mutedForeground, fontSize = 12.sp)
                        inner()
                    }
                },
            )
            BasicTextField(
                value = handler,
                onValueChange = { handler = it },
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(38.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(horizontal = 10.dp, vertical = 9.dp),
                decorationBox = { inner ->
                    Box {
                        if (handler.isBlank()) Text("负责人（智能体 ID 或姓名）", color = colors.mutedForeground, fontSize = 12.sp)
                        inner()
                    }
                },
            )
            if (agents.isNotEmpty()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                ) {
                    sortAgents(agents).take(8).forEach { ag ->
                        AnimatedFilterChip(
                            label = displayName(ag),
                            selected = handler == ag.id,
                        ) { handler = ag.id }
                    }
                }
            }
            BasicTextField(
                value = note,
                onValueChange = { note = it },
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(38.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(horizontal = 10.dp, vertical = 9.dp),
                decorationBox = { inner ->
                    Box {
                        if (note.isBlank()) Text("备注（可选）", color = colors.mutedForeground, fontSize = 12.sp)
                        inner()
                    }
                },
            )
            if (error.isNotBlank()) {
                Text(error, color = colors.destructive, fontSize = 12.sp)
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton("取消", enabled = !saving, onClick = onDismiss)
                SmallButton(if (saving) "保存中…" else "保存", enabled = !saving && title.trim().isNotBlank()) {
                    haptics.tick()
                    saving = true
                    error = ""
                    scope.launch {
                        WorkbenchApi.reviseWorkIssue(
                            id = item.id,
                            title = title.trim(),
                            detail = detail.trim(),
                            kind = kind,
                            project = project.trim(),
                            handler = handler.trim(),
                            status = status,
                            note = note.trim(),
                        ).fold(
                            onSuccess = {
                                saving = false
                                onSaved()
                            },
                            onFailure = { err ->
                                saving = false
                                error = err.message ?: "保存失败"
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun MetaPill(text: String) {
    val colors = LocalWorkbenchColors.current
    Text(
        text = text,
        color = colors.mutedForeground,
        fontSize = 11.5.sp,
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(colors.muted)
            .padding(horizontal = 9.dp, vertical = 3.dp),
    )
}

@Composable
private fun NewWorkIssueDialog(
    defaultProject: String = "projects/astmora",
    projectOptions: List<String> = emptyList(),
    onDismiss: () -> Unit,
    onCreated: (WorkIssueItem) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var kind by remember { mutableStateOf("problem") }
    var title by remember { mutableStateOf("") }
    var detail by remember { mutableStateOf("") }
    var project by remember(defaultProject) { mutableStateOf(defaultProject.ifBlank { "projects/astmora" }) }
    var saving by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    val presets = remember(projectOptions) {
        (projectOptions + listOf("projects/astmora", "projects"))
            .map { it.trim() }
            .filter { it.isNotBlank() }
            .distinct()
            .take(5)
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .padding(horizontal = 20.dp)
                .widthIn(max = 420.dp)
                .fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.background)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(16.dp))
                .padding(18.dp),
        ) {
            Text(
                text = "新建问题或需求",
                color = colors.foreground,
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.horizontalScroll(rememberScrollState()),
            ) {
                listOf("problem", "requirement", "optimization", "bug", "feature").forEach { id ->
                    AnimatedFilterChip(
                        label = issueKindLabel(id),
                        selected = kind == id,
                    ) { kind = id }
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                BasicTextField(
                    value = project,
                    onValueChange = { project = it },
                    singleLine = true,
                    textStyle = TextStyle(
                        color = colors.foreground,
                        fontSize = 12.5.sp,
                        fontFamily = FontFamily.Monospace,
                    ),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(36.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                        .padding(horizontal = 10.dp, vertical = 9.dp),
                    decorationBox = { inner ->
                        Box {
                            if (project.isBlank()) {
                                Text("关联项目路径（例如 projects/astmora）", color = colors.mutedForeground, fontSize = 12.sp)
                            }
                            inner()
                        }
                    },
                )
                if (presets.isNotEmpty()) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.horizontalScroll(rememberScrollState()),
                    ) {
                        presets.forEach { opt ->
                            val selected = project.trim() == opt
                            Text(
                                text = opt,
                                color = if (selected) colors.brandBright else colors.mutedForeground,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(if (selected) colors.brand.copy(alpha = 0.14f) else colors.muted)
                                    .border(
                                        1.dp,
                                        if (selected) colors.brandBright.copy(alpha = 0.45f) else colors.border,
                                        RoundedCornerShape(6.dp),
                                    )
                                    .bouncyClickable(pressedScale = 0.94f) {
                                        haptics.tick()
                                        project = opt
                                    }
                                    .padding(horizontal = 8.dp, vertical = 3.dp),
                            )
                        }
                    }
                }
            }
            BasicTextField(
                value = title,
                onValueChange = { title = it },
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(40.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(horizontal = 12.dp, vertical = 10.dp),
                decorationBox = { inner ->
                    Box {
                        if (title.isBlank()) {
                            Text("一句话概括标题", color = colors.mutedForeground, fontSize = 13.5.sp)
                        }
                        inner()
                    }
                },
            )
            BasicTextField(
                value = detail,
                onValueChange = { detail = it },
                textStyle = TextStyle(color = colors.foreground, fontSize = 13.5.sp, lineHeight = 20.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 84.dp, max = 160.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                    .padding(12.dp),
                decorationBox = { inner ->
                    Box {
                        if (detail.isBlank()) {
                            Text("补充背景、现象或预期效果（可选）", color = colors.mutedForeground, fontSize = 13.sp)
                        }
                        inner()
                    }
                },
            )
            if (error.isNotBlank()) {
                Text(error, color = colors.destructive, fontSize = 12.sp)
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton("取消", enabled = !saving, onClick = onDismiss)
                SmallButton("提交", enabled = !saving && title.trim().isNotBlank()) {
                    haptics.tick()
                    saving = true
                    error = ""
                    scope.launch {
                        WorkbenchApi.createWorkIssue(kind, title.trim(), detail.trim(), project.trim()).fold(
                            onSuccess = {
                                saving = false
                                onCreated(it)
                            },
                            onFailure = {
                                saving = false
                                error = it.message ?: "提交失败"
                            },
                        )
                    }
                }
            }
        }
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

internal data class IssueFilterChipOption(val key: String, val label: String)

/** 问题看板快照：Tab 计数与列表严格同源，任何条目都必须落在某个 Tab 里（工单 #4 / P1）。 */
internal data class IssueBoardSnapshot(
    val scoped: List<WorkIssueItem>,
    val visible: List<WorkIssueItem>,
    val openCount: Int,
    val handlingCount: Int,
    val closedCount: Int,
    val allCount: Int,
)

internal fun issueBoardSnapshot(
    issues: List<WorkIssueItem>,
    statusFilter: IssueViewFilter,
    kindFilter: String,
    projectFilter: String,
    needle: String,
): IssueBoardSnapshot {
    val scoped = issues.filter { item ->
        val matchesKind = kindFilter.isBlank() || issueKindGroup(item.kind) == kindFilter
        val matchesProject = projectFilter.isBlank() || normalizeProjectKey(item.project) == projectFilter
        val matchesQuery = issueMatchesQuery(item, needle)
        matchesKind && matchesProject && matchesQuery
    }
    val visible = scoped.filter { item ->
        when (statusFilter) {
            IssueViewFilter.Queue -> issueStatusBucket(item.status) == "open"
            IssueViewFilter.Handling -> issueStatusBucket(item.status) == "handling"
            IssueViewFilter.Closed -> issueStatusBucket(item.status) == "closed"
            IssueViewFilter.All -> true
        }
    }
    // 工单 #84（要点 2）：「全部」Tab 按活跃度沉底——活跃态（待分派/处理中/待验收）置顶，
    // 已收口（done/dismissed/duplicate/blocked/fixed 等）沉底，不霸占首屏；同桶内新单优先。
    val ordered = if (statusFilter == IssueViewFilter.All) {
        visible.sortedWith(
            compareBy({ issueActiveRank(it.status) }, { -it.id }),
        )
    } else {
        visible
    }
    return IssueBoardSnapshot(
        scoped = scoped,
        visible = ordered,
        openCount = scoped.count { issueStatusBucket(it.status) == "open" },
        handlingCount = scoped.count { issueStatusBucket(it.status) == "handling" },
        closedCount = scoped.count { issueStatusBucket(it.status) == "closed" },
        allCount = scoped.size,
    )
}

/**
 * 「全部」Tab 沉底排序的活跃度权重（工单 #84 要点 2）：0=待分派、1=处理中/待验收（最活跃）、2=已收口。
 */
internal fun issueActiveRank(status: String): Int = when (issueStatusBucket(status)) {
    "open" -> 0
    "handling" -> 1
    else -> 2
}

/**
 * 搜索匹配（工单 #50）：haystack 对齐 Web 端 work-issues.ts `matches` 的基准，
 * 并按 Android 界面实际展示的写法补充：
 * - 关联徽标「与 #X 重复」「被 #X 阻挡」——搜关联编号（如 #2 搜 "1"）能命中；
 * - 跟进备注 note、种类中文名（缺陷/需求/优化…）、状态中文名（已重复/被阻塞/已收口…）。
 * 「被 #X 挡住」为 Web 端写法，一并纳入保证跨端搜索词一致。
 * 纯函数自行 trim + 小写化，不依赖调用方预处理。
 */
internal fun issueMatchesQuery(item: WorkIssueItem, needle: String): Boolean {
    val query = needle.trim().lowercase(Locale.ROOT)
    if (query.isEmpty()) return true
    return listOf(
        item.title,
        item.detail,
        item.project,
        item.handler,
        item.note,
        item.id.toString(),
        "#${item.id}",
        item.duplicateOf?.let { "与 #${it} 重复" }.orEmpty(),
        item.blockedBy?.let { "被 #${it} 阻挡" }.orEmpty(),
        item.blockedBy?.let { "被 #${it} 挡住" }.orEmpty(),
        issueKindLabel(item.kind),
        issueStatusLabel(item.status),
    ).joinToString("\n").lowercase(Locale.ROOT).contains(query)
}

/** 项目展示名：`projects/astmora` / ` astmora ` / `astmora` 都归一为 `astmora`。 */
internal fun projectDisplayName(raw: String): String {
    var name = raw.trim()
    name = name.removePrefix("projects/").removePrefix("/")
    return name.trim()
}

/** 项目筛选键：小写展示名，避免带前缀/空格/大小写差异导致点击胶囊筛出空列表。 */
internal fun normalizeProjectKey(raw: String): String = projectDisplayName(raw).lowercase(Locale.ROOT)

/** 项目胶囊：按归一化展示名去重，同名合并为一个胶囊。 */
internal fun issueProjectChips(issues: List<WorkIssueItem>): List<IssueFilterChipOption> =
    issues.asSequence()
        .map { it.project }
        .filter { it.isNotBlank() }
        .map { IssueFilterChipOption(normalizeProjectKey(it), projectDisplayName(it)) }
        .filter { it.key.isNotBlank() }
        .distinctBy { it.key }
        .sortedBy { it.label.lowercase(Locale.ROOT) }
        .toList()

/** 种类分组：与服务端 `kind_clause` 的分组保持一致（problem 组含 bug，requirement 组含 feature）。 */
internal fun issueKindGroup(kind: String): String = when (kind.trim().lowercase(Locale.ROOT)) {
    "requirement", "feature", "req", "request" -> "requirement"
    "problem", "bug", "issue", "defect" -> "problem"
    "optimization", "optimisation", "improve", "improvement", "enhancement" -> "optimization"
    else -> "other"
}

internal fun issueKindGroupLabel(group: String): String = when (group) {
    "requirement" -> "需求"
    "problem" -> "问题"
    "optimization" -> "优化"
    else -> "其他"
}

/** 种类胶囊：按库里真实存在的种类动态生成，保证每一个筛选项都能命中。 */
internal fun issueKindChips(issues: List<WorkIssueItem>): List<IssueFilterChipOption> {
    val present = issues.map { issueKindGroup(it.kind) }.toSet()
    val ordered = listOf("requirement", "problem", "optimization", "other").filter { it in present }
    return ordered.map { IssueFilterChipOption(it, issueKindGroupLabel(it)) }
}

/**
 * 状态分桶：任何已落库状态都必须能在某个 Tab 里找到（工单 #4 / P1）。
 * `duplicate` / `blocked` / `fixed` / `done` / `dismissed` 全部归入「已收口」。
 * 工单 #84（要点 2）：`review` / `reviewing`（体验官复测中）与 `handling` 同属活跃态，
 * 归入「处理中」，与 Web 端 work-issues.ts `active()` 口径一致；
 * `backlog` 为规划池，与 Web 端 classifyFlowColumn 的 todo 列一致归「待分派」。
 */
internal fun issueStatusBucket(status: String): String = when (status.trim().lowercase(Locale.ROOT)) {
    "open", "backlog" -> "open"
    "handling", "review", "reviewing" -> "handling"
    else -> "closed"
}

internal fun issueKindLabel(kind: String): String = when (kind.trim().lowercase(Locale.ROOT)) {
    "requirement", "feature" -> "需求"
    "problem" -> "问题"
    "bug" -> "缺陷"
    "optimization" -> "优化"
    else -> if (kind.isBlank()) "事项" else "其他"
}

internal fun issueStatusLabel(status: String): String = when (status.trim().lowercase(Locale.ROOT)) {
    "open" -> "待分派"
    "backlog" -> "规划池"
    "handling" -> "处理中"
    "review", "reviewing" -> "待验收"
    "done" -> "已收口"
    "dismissed" -> "已放下"
    "duplicate" -> "已重复"
    "blocked" -> "被阻塞"
    "fixed" -> "已修复"
    else -> if (status.isBlank()) "未知" else "其他"
}

/** 详情页安全模式：崩溃后重建组合时展示，保留可用的返回按钮与崩溃栈摘要。 */
@Composable
private fun WorkIssueDetailFallback(
    throwable: Throwable,
    onBack: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            bottomBorder = true,
            navigation = {
                IconButton(tint = colors.foreground, onClick = onBack) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回问题列表",
                        tint = colors.foreground,
                        modifier = Modifier.size(19.dp),
                    )
                }
            },
            title = "问题详情",
            subtitle = "安全模式",
        )
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 8.dp),
        ) {
            Text(
                text = "详情渲染失败，已切换到安全模式。点左上角返回即可回到问题列表。",
                color = colors.foreground,
                fontSize = 14.sp,
            )
            Text(
                text = "${throwable::class.java.name}: ${throwable.message.orEmpty().take(200)}",
                color = colors.destructive,
                fontSize = 12.sp,
                fontFamily = FontFamily.Monospace,
            )
            WorkbenchCrashSummaryPanel()
        }
    }
}

private fun issueEventSummary(event: WorkIssueEventItem): String {
    val actor = if (event.actor == "user") "你" else event.actor.ifBlank { "系统" }
    return when (event.verb) {
        "filed" -> "$actor 记下"
        "duplicate" -> "$actor 标为与 #${event.relatedId ?: ""} 重复"
        "blocked" -> "$actor 标为被 #${event.relatedId ?: ""} 挡住"
        "unblocked" -> "$actor 解开阻挡"
        "status" -> "$actor 将状态从「${issueStatusLabel(event.fromStatus)}」改为「${issueStatusLabel(event.toStatus)}」"
        "revised" -> if (event.note.isNotBlank()) "$actor 修改了${event.note}" else "$actor 修改了内容"
        else -> "$actor ${event.verb}"
    }
}
