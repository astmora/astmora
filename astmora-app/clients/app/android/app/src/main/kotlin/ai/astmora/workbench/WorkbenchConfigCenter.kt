package ai.astmora.workbench

import android.content.Context
import android.widget.Toast
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.launch

private enum class ConfigCenterTab(val label: String) {
    Env("环境变量"),
    Providers("模型渠道"),
    Security("安全策略"),
}

private data class AndroidProviderPreset(
    val id: String,
    val label: String,
    val vendor: String,
    val baseUrl: String,
    val protocol: String,
)

private val ANDROID_PROVIDER_PRESETS = listOf(
    AndroidProviderPreset("openai", "OpenAI", "openai", "https://api.openai.com/v1", "openai_responses"),
    AndroidProviderPreset("ark", "火山方舟 Ark", "ark", "https://ark.cn-beijing.volces.com/api/v3", "openai_responses"),
    AndroidProviderPreset("deepseek", "DeepSeek", "deepseek", "https://api.deepseek.com/v1", "openai_chat"),
    AndroidProviderPreset("kimi", "Moonshot / Kimi", "kimi", "https://api.moonshot.cn/v1", "openai_chat"),
    AndroidProviderPreset("openrouter", "OpenRouter", "openrouter", "https://openrouter.ai/api/v1", "openai_chat"),
)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ConfigCenterPanel(
    context: Context,
    serverConfigRevision: Int,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()

    var activeTab by remember { mutableStateOf(ConfigCenterTab.Env) }
    var activeCategory by remember { mutableStateOf("all") }
    var envQuery by remember { mutableStateOf("") }
    var exportingEnv by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(true) }
    var busy by remember { mutableStateOf(false) }
    var errorText by remember { mutableStateOf("") }
    var noticeText by remember { mutableStateOf("") }

    var configData by remember { mutableStateOf<ConfigCenterData?>(null) }
    var providers by remember { mutableStateOf<List<LlmProviderItem>>(emptyList()) }
    var securitySnapshot by remember { mutableStateOf<SecurityPolicySnapshot?>(null) }

    // Edit/Add Config dialog
    var editingConfig by remember { mutableStateOf<ConfigCenterItem?>(null) }
    var configDialogOpen by remember { mutableStateOf(false) }

    // Dotenv import dialog
    var importDialogOpen by remember { mutableStateOf(false) }

    // Edit/Add Provider dialog
    var editingProvider by remember { mutableStateOf<LlmProviderItem?>(null) }
    var presetProvider by remember { mutableStateOf<AndroidProviderPreset?>(null) }
    var providerDialogOpen by remember { mutableStateOf(false) }

    suspend fun reloadAll() {
        loading = true
        errorText = ""
        val cfgRes = WorkbenchApi.loadConfigCenter()
        val provRes = WorkbenchApi.listLlmProviders()
        val secRes = WorkbenchApi.getSecurityPolicySnapshot()
        cfgRes.onSuccess { configData = it }.onFailure { errorText = it.message ?: "配置中心加载失败" }
        provRes.onSuccess { providers = it }.onFailure {
            if (errorText.isBlank()) errorText = it.message ?: "渠道列表加载失败"
        }
        secRes.onSuccess { securitySnapshot = it }
        loading = false
    }

    LaunchedEffect(serverConfigRevision) {
        reloadAll()
    }

    // Top summary + segmented tabs
    CardShell {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "统一配置与启动环境变量",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    val data = configData
                    Text(
                        text = if (data != null) {
                            "${data.configuredCount} 项已配置 · ${data.injectedCount} 项已注入 ENV · ${providers.size} 个 API 渠道"
                        } else {
                            "持久化至服务端 SQLite，启动时自动加载并注入环境变量"
                        },
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                }
                TextButton(
                    label = if (loading) "刷新中" else "刷新",
                    enabled = !loading && !busy,
                ) {
                    scope.launch { reloadAll() }
                }
            }

            if ((configData?.restartPendingCount ?: 0) > 0) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand.copy(alpha = 0.12f))
                        .border(1.dp, colors.brand.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Text(
                        text = "有 ${configData?.restartPendingCount} 项启动参数被修改（已同步到当前进程 ENV），重启服务端后作用于初始化阶段。",
                        color = colors.foreground,
                        fontSize = 11.5.sp,
                        lineHeight = 16.sp,
                    )
                }
            }

            Row(
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.muted)
                    .padding(4.dp),
            ) {
                ConfigCenterTab.entries.forEach { tab ->
                    val selected = tab == activeTab
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(34.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(if (selected) colors.card else Color.Transparent)
                            .then(
                                if (selected) Modifier.border(1.dp, colors.border, RoundedCornerShape(8.dp))
                                else Modifier,
                            )
                            .bouncyClickable(pressedScale = 0.96f) {
                                haptics.tick()
                                activeTab = tab
                            },
                    ) {
                        Text(
                            text = tab.label,
                            color = if (selected) colors.foreground else colors.mutedForeground,
                            fontSize = 12.5.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
            }
        }
    }

    if (noticeText.isNotBlank()) {
        Text(
            text = noticeText,
            color = colors.statusOnline,
            fontSize = 12.sp,
            modifier = Modifier.padding(horizontal = 4.dp),
        )
    }
    if (errorText.isNotBlank()) {
        Text(
            text = errorText,
            color = colors.destructive,
            fontSize = 12.sp,
            modifier = Modifier.padding(horizontal = 4.dp),
        )
    }

    AnimatedContent(
        targetState = activeTab,
        transitionSpec = { fadeIn(tween(170)) togetherWith fadeOut(tween(120)) },
        label = "config-center-tab",
    ) { selectedTab ->
    when (selectedTab) {
        ConfigCenterTab.Env -> {
            val data = configData
            val items = data?.items.orEmpty()
            val categories = data?.categories.orEmpty()
            val needle = envQuery.trim().lowercase()
            val filtered = items.filter { item ->
                val matchesCat = activeCategory == "all" || item.category == activeCategory
                val matchesQuery = needle.isBlank() || listOf(
                    item.key,
                    item.label,
                    item.description,
                    item.category,
                    if (item.isSecret) "" else item.value,
                ).any { it.lowercase().contains(needle) }
                matchesCat && matchesQuery
            }

            CardShell {
                Column(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                    ) {
                        Text(
                            text = "配置项 (${filtered.size})",
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            TextButton(
                                label = if (exportingEnv) "导出中" else "导出 .env",
                                enabled = !busy && !exportingEnv,
                            ) {
                                haptics.tick()
                                exportingEnv = true
                                errorText = ""
                                scope.launch {
                                    WorkbenchApi.exportConfigEnv(includeSecrets = false).fold(
                                        onSuccess = { dotenv ->
                                            copyText(dotenv)
                                            haptics.confirm()
                                            noticeText = "已复制 .env 配置到剪贴板（脱敏）"
                                            Toast.makeText(context, "已复制 .env", Toast.LENGTH_SHORT).show()
                                        },
                                        onFailure = { err ->
                                            haptics.reject()
                                            errorText = err.message ?: "导出 .env 失败"
                                        },
                                    )
                                    exportingEnv = false
                                }
                            }
                            TextButton(label = "导入 .env", enabled = !busy) {
                                importDialogOpen = true
                            }
                            SmallButton(label = "新增", enabled = !busy) {
                                editingConfig = null
                                configDialogOpen = true
                            }
                        }
                    }

                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 4.dp),
                    ) {
                        SearchField(
                            value = envQuery,
                            onValueChange = { envQuery = it },
                            placeholder = "搜索配置键、说明或分类",
                            bordered = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }

                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState())
                            .padding(horizontal = 14.dp, vertical = 4.dp),
                    ) {
                        ConfigChip(
                            label = "全部",
                            selected = activeCategory == "all",
                            onClick = { activeCategory = "all" },
                        )
                        categories.forEach { cat ->
                            ConfigChip(
                                label = cat.label,
                                selected = activeCategory == cat.id,
                                onClick = { activeCategory = cat.id },
                            )
                        }
                    }

                    Spacer(modifier = Modifier.height(6.dp))

                    if (loading && items.isEmpty()) {
                        Column(modifier = Modifier.padding(10.dp)) {
                            ShimmerSkeletonRows(count = 4, chatMode = false)
                        }
                    } else if (filtered.isEmpty()) {
                        Text(
                            text = if (needle.isNotBlank()) "没有匹配的环境变量配置项。" else "当前分类暂无配置项，可点击上方「新增」或「导入 .env」。",
                            color = colors.mutedForeground,
                            fontSize = 12.5.sp,
                            modifier = Modifier.padding(14.dp),
                        )
                    } else {
                        filtered.forEach { item ->
                            Box(
                                modifier = Modifier
                                    .padding(horizontal = 14.dp)
                                    .fillMaxWidth()
                                    .height(1.dp)
                                    .background(colors.border.copy(alpha = 0.55f)),
                            )
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .bouncyClickable(enabled = !busy, pressedScale = 0.985f) {
                                        haptics.tick()
                                        editingConfig = item
                                        configDialogOpen = true
                                    }
                                    .padding(horizontal = 14.dp, vertical = 11.dp),
                            ) {
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(3.dp),
                                    modifier = Modifier.weight(1f),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = item.key,
                                            color = colors.foreground,
                                            fontSize = 12.5.sp,
                                            fontFamily = FontFamily.Monospace,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        if (item.activeInEnv && item.injectEnv) {
                                            StatusPill(text = "ENV", active = true)
                                        }
                                        if (item.isSecret) {
                                            StatusPill(text = "密钥", active = false)
                                        }
                                        if (item.restartPending) {
                                            StatusPill(text = "待重启", active = false)
                                        }
                                    }
                                    if (item.label != item.key) {
                                        Text(
                                            text = item.label,
                                            color = colors.mutedForeground,
                                            fontSize = 11.5.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Text(
                                        text = when {
                                            item.hasValue -> item.value
                                            item.defaultValue.isNotBlank() -> "默认: ${item.defaultValue}"
                                            else -> "未配置"
                                        },
                                        color = if (item.hasValue) colors.foreground.copy(alpha = 0.85f) else colors.mutedForeground.copy(alpha = 0.7f),
                                        fontSize = 11.5.sp,
                                        fontFamily = FontFamily.Monospace,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                if (item.source == "database") {
                                    TextButton(
                                        label = if (item.isBuiltin) "重置" else "删除",
                                        enabled = !busy,
                                    ) {
                                        scope.launch {
                                            busy = true
                                            WorkbenchApi.deleteConfigItem(item.key)
                                                .onSuccess {
                                                    noticeText = "已清除 ${item.key}"
                                                    reloadAll()
                                                }
                                                .onFailure { errorText = it.message ?: "删除失败" }
                                            busy = false
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        ConfigCenterTab.Providers -> {
            CardShell {
                Column(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "API 渠道 (${providers.size})",
                                color = colors.foreground,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = "配置后点击扫描即可在对话模型弹窗中选用",
                                color = colors.mutedForeground,
                                fontSize = 11.5.sp,
                            )
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            TextButton(
                                label = "扫描模型",
                                enabled = !busy && providers.isNotEmpty(),
                            ) {
                                scope.launch {
                                    busy = true
                                    errorText = ""
                                    WorkbenchApi.scanLlmProviders()
                                        .onSuccess { count ->
                                            noticeText = "扫描完成，发现 $count 个上游模型"
                                            Toast.makeText(context, noticeText, Toast.LENGTH_SHORT).show()
                                            reloadAll()
                                        }
                                        .onFailure { errorText = it.message ?: "扫描失败" }
                                    busy = false
                                }
                            }
                            SmallButton(label = "添加", enabled = !busy) {
                                editingProvider = null
                                presetProvider = null
                                providerDialogOpen = true
                            }
                        }
                    }

                    if (providers.isEmpty()) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                        ) {
                            Text(
                                text = "尚未接入任何 API 渠道，选择一个预设快速添加：",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                            )
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                ANDROID_PROVIDER_PRESETS.forEach { preset ->
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(8.dp))
                                            .background(colors.muted)
                                            .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                                            .clickable(enabled = !busy) {
                                                editingProvider = null
                                                presetProvider = preset
                                                providerDialogOpen = true
                                            }
                                            .padding(horizontal = 10.dp, vertical = 6.dp),
                                    ) {
                                        Text(
                                            text = "+ ${preset.label}",
                                            color = colors.foreground,
                                            fontSize = 12.sp,
                                        )
                                    }
                                }
                            }
                        }
                    } else {
                        providers.forEach { prov ->
                            val isBuiltin = prov.builtin || prov.id.equals("astmora-official", ignoreCase = true)
                            Box(
                                modifier = Modifier
                                    .padding(horizontal = 14.dp)
                                    .fillMaxWidth()
                                    .height(1.dp)
                                    .background(colors.border.copy(alpha = 0.55f)),
                            )
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .then(
                                        if (!isBuiltin) {
                                            Modifier.clickable(enabled = !busy) {
                                                editingProvider = prov
                                                presetProvider = null
                                                providerDialogOpen = true
                                            }
                                        } else {
                                            Modifier
                                        },
                                    )
                                    .padding(horizontal = 14.dp, vertical = 12.dp),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(8.dp)
                                        .clip(CircleShape)
                                        .background(if (prov.enabled) colors.statusOnline else colors.mutedForeground.copy(alpha = 0.4f)),
                                )
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(2.dp),
                                    modifier = Modifier.weight(1f),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = if (isBuiltin) "官方渠道" else prov.id,
                                            color = colors.foreground,
                                            fontSize = 13.5.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                        if (isBuiltin) {
                                            StatusPill(text = "内置托管", active = true)
                                        } else {
                                            StatusPill(
                                                text = if (prov.defaultProtocol == "openai_responses") "Responses" else "Chat",
                                                active = false,
                                            )
                                            if (prov.hasApiKey) {
                                                StatusPill(text = "Key 已配", active = true)
                                            }
                                        }
                                    }
                                    Text(
                                        text = if (isBuiltin) "由 Astmora Hub 自动托管，不可手动增删或修改配置" else prov.baseUrl,
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                        fontFamily = if (isBuiltin) FontFamily.Default else FontFamily.Monospace,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                if (isBuiltin) {
                                    WorkbenchSwitch(
                                        checked = prov.enabled,
                                        onCheckedChange = { nextEnabled ->
                                            if (busy) return@WorkbenchSwitch
                                            scope.launch {
                                                busy = true
                                                errorText = ""
                                                WorkbenchApi.setLlmProviderEnabled(prov.id, nextEnabled)
                                                    .onSuccess {
                                                        noticeText = if (nextEnabled) "已启用官方渠道" else "已停用官方渠道"
                                                        reloadAll()
                                                    }
                                                    .onFailure { errorText = it.message ?: "切换状态失败" }
                                                busy = false
                                            }
                                        },
                                    )
                                } else {
                                    TextButton(label = "删除", enabled = !busy) {
                                        scope.launch {
                                            busy = true
                                            WorkbenchApi.deleteLlmProvider(prov.id)
                                                .onSuccess {
                                                    noticeText = "已删除渠道 ${prov.id}"
                                                    reloadAll()
                                                }
                                                .onFailure { errorText = it.message ?: "删除失败" }
                                            busy = false
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        ConfigCenterTab.Security -> {
            val policy = securitySnapshot?.policy ?: configData?.securityPolicy
            val sandbox = securitySnapshot?.sandbox
            val hooks = securitySnapshot?.hooks.orEmpty()
            val allowKeys = policy?.allowApprovalKeys.orEmpty()
            val denyRules = policy?.denyRules.orEmpty()
            val projectColor = Color(0xFFA78BFA)

            CardShell {
                Column(
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(3.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    text = "运行安全与沙箱策略",
                                    color = colors.foreground,
                                    fontSize = 14.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                if (sandbox != null) {
                                    val sbColor = if (sandbox.enforced) colors.statusOnline else colors.mutedForeground
                                    Text(
                                        text = buildString {
                                            append(sandbox.backend)
                                            if (sandbox.abiVersion != null) append(" v${sandbox.abiVersion}")
                                        },
                                        color = sbColor,
                                        fontSize = 10.sp,
                                        fontFamily = FontFamily.Monospace,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(999.dp))
                                            .background(sbColor.copy(alpha = 0.14f))
                                            .border(1.dp, sbColor.copy(alpha = 0.35f), RoundedCornerShape(999.dp))
                                            .padding(horizontal = 6.dp, vertical = 1.dp),
                                    )
                                }
                            }
                            Text(
                                text = "修改后自动持久化，并与 .astmora/policy.yaml 协同生效",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                            )
                        }
                        TextButton(
                            label = "重载策略",
                            enabled = !busy && !loading,
                        ) {
                            scope.launch {
                                busy = true
                                WorkbenchApi.reloadSecurityPolicy()
                                    .onSuccess { snap ->
                                        securitySnapshot = snap
                                        noticeText = "已重载策略（${snap.hooks.size} 个 Hooks）"
                                        reloadAll()
                                    }
                                    .onFailure { errorText = it.message ?: "重载失败" }
                                busy = false
                            }
                        }
                    }

                    val modes = listOf(
                        "read_only" to "只读模式",
                        "workspace_write" to "工作区写入",
                        "danger_full_access" to "完全权限",
                    )
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        modes.forEach { (id, label) ->
                            val selected = policy?.mode == id
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .weight(1f)
                                    .height(36.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.muted)
                                    .border(
                                        1.dp,
                                        if (selected) colors.brand.copy(alpha = 0.55f) else colors.border,
                                        RoundedCornerShape(8.dp),
                                    )
                                    .clickable(enabled = !busy && policy != null) {
                                        scope.launch {
                                            busy = true
                                            WorkbenchApi.updateSecurityPolicy(mode = id)
                                                .onSuccess {
                                                    noticeText = "安全模式已更新为 $label"
                                                    reloadAll()
                                                }
                                                .onFailure { errorText = it.message ?: "更新失败" }
                                            busy = false
                                        }
                                    },
                            ) {
                                Text(
                                    text = label,
                                    color = if (selected) colors.brandBright else colors.foreground,
                                    fontSize = 12.sp,
                                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                                )
                            }
                        }
                    }

                    if (policy != null) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "高危操作交互审批",
                                    color = colors.foreground,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Text(
                                    text = "越界写入或危险命令时弹窗请用户确认",
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                )
                            }
                            WorkbenchSwitch(
                                checked = policy.allowInteractiveApprovals,
                                enabled = !busy,
                                onCheckedChange = { next ->
                                    scope.launch {
                                        busy = true
                                        WorkbenchApi.updateSecurityPolicy(allowInteractiveApprovals = next)
                                            .onSuccess {
                                                noticeText = "交互审批开关已保存"
                                                reloadAll()
                                            }
                                            .onFailure { errorText = it.message ?: "更新失败" }
                                        busy = false
                                    }
                                },
                            )
                        }

                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "OS 级命令沙箱",
                                    color = colors.foreground,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Text(
                                    text = "隔离命令执行的系统目录与敏感路径",
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                )
                            }
                            WorkbenchSwitch(
                                checked = policy.enableOsSandbox,
                                enabled = !busy,
                                onCheckedChange = { next ->
                                    scope.launch {
                                        busy = true
                                        WorkbenchApi.updateSecurityPolicy(enableOsSandbox = next)
                                            .onSuccess {
                                                noticeText = "沙箱开关已保存"
                                                reloadAll()
                                            }
                                            .onFailure { errorText = it.message ?: "更新失败" }
                                        busy = false
                                    }
                                },
                            )
                        }
                    }
                }
            }

            CardShell {
                Column(
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            text = "项目持久化规则与 Hooks",
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        val policyPath = securitySnapshot?.projectPolicyPath.orEmpty()
                        Text(
                            text = if (policyPath.isNotBlank()) policyPath else ".astmora/policy.yaml",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }

                    Text(
                        text = "持久化放行键 (${allowKeys.size}) · 禁用规则 (${denyRules.size})",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    if (allowKeys.isEmpty() && denyRules.isEmpty()) {
                        Text(
                            text = "暂无持久化规则；在聊天审批卡片点击「本项目永久」会自动写入 .astmora/policy.yaml。",
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                        )
                    } else {
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            allowKeys.forEach { key ->
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(projectColor.copy(alpha = 0.12f))
                                        .border(1.dp, projectColor.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                                        .clickable(enabled = !busy) {
                                            scope.launch {
                                                busy = true
                                                val nextKeys = allowKeys.filterNot { it == key }
                                                WorkbenchApi.updateSecurityPolicy(allowApprovalKeys = nextKeys)
                                                    .onSuccess {
                                                        noticeText = "已移除放行键 $key"
                                                        reloadAll()
                                                    }
                                                    .onFailure { errorText = it.message ?: "移除失败" }
                                                busy = false
                                            }
                                        }
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                ) {
                                    Text(
                                        text = "allow:$key ×",
                                        color = projectColor,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                            }
                            denyRules.forEach { rule ->
                                Text(
                                    text = "deny:$rule",
                                    color = colors.destructive,
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.destructive.copy(alpha = 0.12f))
                                        .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                )
                            }
                        }
                    }

                    Text(
                        text = "已加载项目 Hooks (${hooks.size})",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    if (hooks.isEmpty()) {
                        Text(
                            text = "未配置工具钩子；在项目目录运行 /policy init 可生成模板。",
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                        )
                    } else {
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            hooks.forEach { hook ->
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(3.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(colors.background)
                                        .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                        .padding(horizontal = 10.dp, vertical = 8.dp),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = hook.id,
                                            color = colors.foreground,
                                            fontSize = 12.sp,
                                            fontFamily = FontFamily.Monospace,
                                            fontWeight = FontWeight.Medium,
                                        )
                                        Text(
                                            text = hook.event,
                                            color = colors.mutedForeground,
                                            fontSize = 10.sp,
                                            fontFamily = FontFamily.Monospace,
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(5.dp))
                                                .background(colors.muted)
                                                .padding(horizontal = 5.dp, vertical = 1.dp),
                                        )
                                        if (hook.blocking) {
                                            Text(
                                                text = "blocking",
                                                color = colors.statusRunning,
                                                fontSize = 10.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(5.dp))
                                                    .background(colors.statusRunning.copy(alpha = 0.14f))
                                                    .padding(horizontal = 5.dp, vertical = 1.dp),
                                            )
                                        }
                                    }
                                    val filterDesc = buildString {
                                        append(if (hook.tools.isNotEmpty()) hook.tools.joinToString(",") else "*")
                                        if (hook.pathGlobs.isNotEmpty()) {
                                            append(" · ")
                                            append(hook.pathGlobs.joinToString(","))
                                        }
                                    }
                                    Text(
                                        text = filterDesc,
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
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

    if (configDialogOpen) {
        ConfigItemEditDialog(
            initial = editingConfig,
            busy = busy,
            onDismiss = { configDialogOpen = false },
            onSave = { key, value, category, description, isSecret, injectEnv, enabled ->
                scope.launch {
                    busy = true
                    errorText = ""
                    WorkbenchApi.upsertConfigItem(
                        key = key,
                        value = value,
                        category = category,
                        description = description,
                        isSecret = isSecret,
                        injectEnv = injectEnv,
                        enabled = enabled,
                        preserveSecretIfEmpty = editingConfig?.let { it.isSecret && it.hasValue } == true,
                    ).onSuccess { saved ->
                        configDialogOpen = false
                        noticeText = "${saved.key} 已保存${if (saved.activeInEnv) "并注入进程 ENV" else ""}"
                        reloadAll()
                    }.onFailure {
                        errorText = it.message ?: "保存失败"
                    }
                    busy = false
                }
            },
        )
    }

    if (importDialogOpen) {
        DotenvImportDialog(
            busy = busy,
            onDismiss = { importDialogOpen = false },
            onImport = { text ->
                scope.launch {
                    busy = true
                    errorText = ""
                    WorkbenchApi.importConfigDotenv(text, overwrite = true)
                        .onSuccess { imported ->
                            importDialogOpen = false
                            noticeText = "已导入 $imported 条环境变量并注入进程"
                            reloadAll()
                        }
                        .onFailure {
                            errorText = it.message ?: "导入失败"
                        }
                    busy = false
                }
            },
        )
    }

    if (providerDialogOpen) {
        LlmProviderEditDialog(
            existing = editingProvider,
            preset = presetProvider,
            busy = busy,
            onDismiss = { providerDialogOpen = false },
            onSave = { id, vendor, baseUrl, apiKey, protocol, enabled ->
                scope.launch {
                    busy = true
                    errorText = ""
                    WorkbenchApi.upsertLlmProvider(
                        id = id,
                        vendor = vendor,
                        baseUrl = baseUrl,
                        apiKey = apiKey,
                        defaultProtocol = protocol,
                        enabled = enabled,
                    ).onSuccess {
                        providerDialogOpen = false
                        noticeText = "渠道 $id 已保存，可点击「扫描模型」拉取可用模型"
                        reloadAll()
                    }.onFailure {
                        errorText = it.message ?: "保存渠道失败"
                    }
                    busy = false
                }
            },
        )
    }
}

@Composable
private fun ConfigChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.muted)
            .border(
                1.dp,
                if (selected) colors.brand.copy(alpha = 0.5f) else colors.border,
                RoundedCornerShape(8.dp),
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 5.dp),
    ) {
        Text(
            text = label,
            color = if (selected) colors.brandBright else colors.mutedForeground,
            fontSize = 11.5.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
        )
    }
}

@Composable
private fun StatusPill(text: String, active: Boolean) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(5.dp))
            .background(if (active) colors.statusOnline.copy(alpha = 0.16f) else colors.muted)
            .padding(horizontal = 5.dp, vertical = 1.dp),
    ) {
        Text(
            text = text,
            color = if (active) colors.statusOnline else colors.mutedForeground,
            fontSize = 10.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun ConfigTextField(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    enabled: Boolean = true,
    secret: Boolean = false,
    singleLine: Boolean = true,
) {
    val colors = LocalWorkbenchColors.current
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(
            text = label,
            color = colors.foreground,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
        )
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            enabled = enabled,
            singleLine = singleLine,
            visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
            textStyle = TextStyle(
                color = if (enabled) colors.foreground else colors.mutedForeground,
                fontSize = 13.sp,
                fontFamily = FontFamily.Monospace,
            ),
            cursorBrush = SolidColor(colors.brandBright),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = if (singleLine) 38.dp else 110.dp)
                .clip(RoundedCornerShape(8.dp))
                .background(colors.background)
                .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                .padding(horizontal = 10.dp, vertical = 9.dp),
            decorationBox = { inner ->
                Box {
                    if (value.isBlank()) {
                        Text(
                            text = placeholder,
                            color = colors.mutedForeground.copy(alpha = 0.7f),
                            fontSize = 12.sp,
                        )
                    }
                    inner()
                }
            },
        )
    }
}

@Composable
private fun ConfigItemEditDialog(
    initial: ConfigCenterItem?,
    busy: Boolean,
    onDismiss: () -> Unit,
    onSave: (String, String, String, String, Boolean, Boolean, Boolean) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var key by remember(initial) { mutableStateOf(initial?.key.orEmpty()) }
    var value by remember(initial) {
        mutableStateOf(
            if (initial == null || initial.isSecret) "" else if (initial.hasValue) initial.value else "",
        )
    }
    var description by remember(initial) { mutableStateOf(initial?.description.orEmpty()) }
    var isSecret by remember(initial) { mutableStateOf(initial?.isSecret ?: false) }
    var injectEnv by remember(initial) { mutableStateOf(initial?.injectEnv ?: true) }
    var enabled by remember(initial) { mutableStateOf(initial?.enabled ?: true) }
    val category = initial?.category ?: "custom"
    val isBuiltin = initial?.isBuiltin == true

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            Text(
                text = if (initial == null) "新增环境变量" else "配置 ${initial.key}",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            ConfigTextField(
                label = "变量名 (Key)",
                value = key,
                onValueChange = { key = it },
                placeholder = "例如 HTTPS_PROXY 或 ARK_API_KEY",
                enabled = !isBuiltin,
            )
            ConfigTextField(
                label = "配置值 (Value)",
                value = value,
                onValueChange = { value = it },
                placeholder = if (initial?.isSecret == true && initial.hasValue) "已设置密钥，留空保持原值" else "输入配置值",
                secret = isSecret,
            )
            ConfigTextField(
                label = "说明（可选）",
                value = description,
                onValueChange = { description = it },
                placeholder = "用途备注",
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("启动与运行时注入环境变量 (ENV)", color = colors.foreground, fontSize = 12.5.sp)
                WorkbenchSwitch(checked = injectEnv, onCheckedChange = { injectEnv = it })
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("敏感密钥（界面脱敏）", color = colors.foreground, fontSize = 12.5.sp)
                WorkbenchSwitch(checked = isSecret, onCheckedChange = { isSecret = it })
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("启用该配置", color = colors.foreground, fontSize = 12.5.sp)
                WorkbenchSwitch(checked = enabled, onCheckedChange = { enabled = it })
            }
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(
                    label = if (busy) "保存中" else "保存",
                    enabled = !busy && key.isNotBlank(),
                ) {
                    onSave(key, value, category, description, isSecret, injectEnv, enabled)
                }
            }
        }
    }
}

@Composable
private fun DotenvImportDialog(
    busy: Boolean,
    onDismiss: () -> Unit,
    onImport: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var text by remember { mutableStateOf("") }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .padding(16.dp),
        ) {
            Text(
                text = "批量导入 .env 环境变量",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            ConfigTextField(
                label = "每行一条 KEY=VALUE",
                value = text,
                onValueChange = { text = it },
                placeholder = "HTTPS_PROXY=http://127.0.0.1:7890\nARK_API_KEY=...",
                singleLine = false,
            )
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(
                    label = if (busy) "导入中" else "导入并注入",
                    enabled = !busy && text.isNotBlank(),
                ) {
                    onImport(text)
                }
            }
        }
    }
}

@Composable
private fun LlmProviderEditDialog(
    existing: LlmProviderItem?,
    preset: AndroidProviderPreset?,
    busy: Boolean,
    onDismiss: () -> Unit,
    onSave: (String, String, String, String, String, Boolean) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var id by remember(existing, preset) { mutableStateOf(existing?.id ?: preset?.id.orEmpty()) }
    var vendor by remember(existing, preset) { mutableStateOf(existing?.vendor ?: preset?.vendor.orEmpty()) }
    var baseUrl by remember(existing, preset) { mutableStateOf(existing?.baseUrl ?: preset?.baseUrl.orEmpty()) }
    var apiKey by remember(existing, preset) { mutableStateOf("") }
    var protocol by remember(existing, preset) {
        mutableStateOf(existing?.defaultProtocol ?: preset?.protocol ?: "openai_responses")
    }
    var enabled by remember(existing, preset) { mutableStateOf(existing?.enabled ?: true) }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            Text(
                text = if (existing != null) "编辑渠道 ${existing.id}" else "添加 API 渠道",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            ConfigTextField(
                label = "渠道 ID",
                value = id,
                onValueChange = { id = it },
                placeholder = "例如 openai / ark / deepseek",
                enabled = existing == null,
            )
            ConfigTextField(
                label = "厂商标识",
                value = vendor,
                onValueChange = { vendor = it },
                placeholder = "例如 openai / ark",
            )
            ConfigTextField(
                label = "Base URL",
                value = baseUrl,
                onValueChange = { baseUrl = it },
                placeholder = "https://api.openai.com/v1",
            )
            ConfigTextField(
                label = "API Key",
                value = apiKey,
                onValueChange = { apiKey = it },
                placeholder = if (existing?.hasApiKey == true) "已配置密钥，留空保持不变" else "sk-...",
                secret = true,
            )
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                listOf("openai_responses" to "Responses", "openai_chat" to "Chat").forEach { (proto, label) ->
                    val selected = protocol == proto
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(34.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.muted)
                            .border(
                                1.dp,
                                if (selected) colors.brand.copy(alpha = 0.5f) else colors.border,
                                RoundedCornerShape(8.dp),
                            )
                            .clickable { protocol = proto },
                    ) {
                        Text(
                            text = label,
                            color = if (selected) colors.brandBright else colors.foreground,
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                        )
                    }
                }
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("启用渠道", color = colors.foreground, fontSize = 12.5.sp)
                WorkbenchSwitch(checked = enabled, onCheckedChange = { enabled = it })
            }
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                val reservedOfficialId = existing == null && id.trim().equals("astmora-official", ignoreCase = true)
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(
                    label = if (busy) "保存中" else "保存渠道",
                    enabled = !busy && id.isNotBlank() && baseUrl.isNotBlank() && !reservedOfficialId,
                ) {
                    onSave(id, vendor.ifBlank { id }, baseUrl, apiKey, protocol, enabled)
                }
            }
        }
    }
}
