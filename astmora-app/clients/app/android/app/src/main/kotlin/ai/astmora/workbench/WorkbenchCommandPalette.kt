package ai.astmora.workbench

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import java.util.Locale

@Immutable
internal data class SlashCommandItem(
    val id: String,
    val cmd: String,
    val aliases: List<String>,
    val argHint: String = "",
    val title: String,
    val description: String,
    val iconRes: Int,
)

internal sealed interface ParsedAndroidSlashCommand {
    data object None : ParsedAndroidSlashCommand
    data class Escaped(val text: String) : ParsedAndroidSlashCommand
    data class Command(val spec: SlashCommandItem, val arg: String, val rawCmd: String) : ParsedAndroidSlashCommand
    data class Unknown(val rawCmd: String, val arg: String) : ParsedAndroidSlashCommand
}

internal val ANDROID_SLASH_COMMANDS: List<SlashCommandItem> = listOf(
    SlashCommandItem(
        id = "model",
        cmd = "/model",
        aliases = listOf("/acp", "/engine"),
        title = "切换模型与引擎",
        description = "打开 API / ACP 模型与引擎选择面板",
        iconRes = R.drawable.ic_lucide_zap,
    ),
    SlashCommandItem(
        id = "new",
        cmd = "/new",
        aliases = listOf("/session"),
        argHint = "[窗口标题]",
        title = "新建对话窗口",
        description = "为当前智能体开启独立会话窗口",
        iconRes = R.drawable.ic_lucide_plus,
    ),
    SlashCommandItem(
        id = "mode",
        cmd = "/mode",
        aliases = listOf("/security"),
        argHint = "[read_only|workspace_write|danger_full_access]",
        title = "切换权限模式",
        description = "切换只读、工作区写入或完全权限",
        iconRes = R.drawable.ic_lucide_shield_check,
    ),
    SlashCommandItem(
        id = "stop",
        cmd = "/stop",
        aliases = emptyList(),
        title = "停止当前运行",
        description = "立即中止当前正在执行的回复或工具调用",
        iconRes = R.drawable.ic_lucide_circle_stop,
    ),
    SlashCommandItem(
        id = "palette",
        cmd = "/palette",
        aliases = listOf("/cmd"),
        title = "打开全局命令面板",
        description = "快速搜索智能体、跳转页面与切换主题",
        iconRes = R.drawable.ic_lucide_search,
    ),
    SlashCommandItem(
        id = "agents",
        cmd = "/agents",
        aliases = listOf("/agent", "/list"),
        argHint = "[名称或ID]",
        title = "切换智能体",
        description = "打开命令面板或直接按名称切换智能体",
        iconRes = R.drawable.ic_lucide_users,
    ),
    SlashCommandItem(
        id = "plugins",
        cmd = "/plugins",
        aliases = listOf("/blueprints"),
        title = "打开插件与能力中心",
        description = "管理插件、角色模板、市场与 MCP 服务",
        iconRes = R.drawable.ic_lucide_sparkles,
    ),
    SlashCommandItem(
        id = "contacts",
        cmd = "/contacts",
        aliases = emptyList(),
        title = "打开通讯录",
        description = "浏览所有智能体成员并管理记忆与赋能",
        iconRes = R.drawable.ic_lucide_users,
    ),
    SlashCommandItem(
        id = "settings",
        cmd = "/settings",
        aliases = emptyList(),
        title = "打开设置",
        description = "主机切换、系统配置中心与主题外观",
        iconRes = R.drawable.ic_lucide_settings,
    ),
    SlashCommandItem(
        id = "help",
        cmd = "/help",
        aliases = listOf("/?"),
        title = "查看全部命令",
        description = "列出可用快捷斜杠指令（// 可发送原文字面斜杠）",
        iconRes = R.drawable.ic_lucide_terminal,
    ),
)

internal fun findAndroidSlashCommand(rawCmd: String): SlashCommandItem? {
    val lower = rawCmd.lowercase(Locale.ROOT)
    return ANDROID_SLASH_COMMANDS.firstOrNull { item ->
        item.cmd == lower || item.aliases.any { it == lower }
    }
}

internal fun parseAndroidSlashCommand(input: String): ParsedAndroidSlashCommand {
    val trimmed = input.trim()
    if (!trimmed.startsWith("/") || trimmed.contains('\n')) {
        return ParsedAndroidSlashCommand.None
    }
    if (trimmed.startsWith("//")) {
        return ParsedAndroidSlashCommand.Escaped(trimmed.substring(1))
    }
    val spaceIdx = trimmed.indexOf(' ')
    val rawCmd = (if (spaceIdx == -1) trimmed else trimmed.substring(0, spaceIdx)).lowercase(Locale.ROOT)
    val arg = if (spaceIdx == -1) "" else trimmed.substring(spaceIdx + 1).trim()
    val spec = findAndroidSlashCommand(rawCmd) ?: return ParsedAndroidSlashCommand.Unknown(rawCmd, arg)
    return ParsedAndroidSlashCommand.Command(spec = spec, arg = arg, rawCmd = rawCmd)
}

internal fun matchAndroidSlashCommands(draft: String): List<SlashCommandItem> {
    if (!draft.startsWith("/") || draft.startsWith("//") || draft.contains('\n') || draft.contains(' ')) {
        return emptyList()
    }
    val query = draft.lowercase(Locale.ROOT)
    if (query == "/") return ANDROID_SLASH_COMMANDS
    val needle = query.removePrefix("/")
    return ANDROID_SLASH_COMMANDS.filter { item ->
        item.cmd.startsWith(query) ||
            item.aliases.any { it.startsWith(query) } ||
            item.title.lowercase(Locale.ROOT).contains(needle) ||
            item.description.lowercase(Locale.ROOT).contains(needle)
    }
}

@Composable
internal fun SlashCommandPopup(
    matches: List<SlashCommandItem>,
    onSelect: (SlashCommandItem) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    AnimatedVisibility(
        visible = matches.isNotEmpty(),
        enter = expandVertically(
            animationSpec = spring(
                dampingRatio = Spring.DampingRatioNoBouncy,
                stiffness = Spring.StiffnessMediumLow,
            ),
        ) + fadeIn(tween(150)),
        exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
        modifier = modifier,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(bottom = 8.dp)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.popover)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(14.dp))
                .heightIn(max = 220.dp),
        ) {
            LazyColumn(
                verticalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(6.dp),
            ) {
                items(matches, key = { it.id }) { item ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .bouncyClickable(pressedScale = 0.98f) {
                                haptics.tick()
                                onSelect(item)
                            }
                            .padding(horizontal = 10.dp, vertical = 7.dp),
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(26.dp)
                                .clip(RoundedCornerShape(7.dp))
                                .background(colors.muted),
                        ) {
                            Icon(
                                painter = painterResource(item.iconRes),
                                contentDescription = null,
                                tint = colors.brandBright,
                                modifier = Modifier.size(13.dp),
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    text = item.cmd,
                                    color = colors.brandBright,
                                    fontSize = 12.sp,
                                    fontFamily = FontFamily.Monospace,
                                    fontWeight = FontWeight.SemiBold,
                                )
                                Text(
                                    text = item.title,
                                    color = colors.foreground,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Text(
                                text = item.description,
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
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

internal enum class PaletteDestination {
    Notices,
    GlobalBoard,
    Plugins,
    Contacts,
    Files,
    Issues,
    Settings,
}

@Composable
internal fun CommandPaletteDialog(
    agents: List<AgentSummary>,
    themeMode: WorkbenchThemeMode,
    onSelectAgent: (String) -> Unit,
    onOpenDestination: (PaletteDestination) -> Unit,
    onSelectTheme: (WorkbenchThemeMode) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var query by remember { mutableStateOf("") }
    val focusRequester = remember { FocusRequester() }
    val needle = query.trim().lowercase(Locale.ROOT)

    LaunchedEffect(Unit) {
        runCatching { focusRequester.requestFocus() }
    }

    val matchedAgents = remember(agents, needle) {
        sortAgents(agents).filter { item ->
            needle.isEmpty() ||
                displayName(item).lowercase(Locale.ROOT).contains(needle) ||
                item.nickname.lowercase(Locale.ROOT).contains(needle) ||
                item.name.lowercase(Locale.ROOT).contains(needle) ||
                item.role.lowercase(Locale.ROOT).contains(needle) ||
                item.id.lowercase(Locale.ROOT).contains(needle)
        }
    }

    val destinations = remember(needle) {
        listOf(
            Triple(PaletteDestination.Notices, "服务通知", "系统报错、任务提醒与 L0-L3 注意力总线"),
            Triple(PaletteDestination.GlobalBoard, "全局实时看板", "跨会话工作焦点、DAG 与定时日程"),
            Triple(PaletteDestination.Plugins, "插件与官方市场", "安装插件、角色模板与 MCP 服务"),
            Triple(PaletteDestination.Contacts, "通讯录", "管理智能体成员、记忆与插件配置"),
            Triple(PaletteDestination.Files, "工作区文件", "浏览、编辑与上传本机或远端文件"),
            Triple(PaletteDestination.Issues, "问题与优化", "工作台任务看板与关联追踪"),
            Triple(PaletteDestination.Settings, "设置与配置中心", "服务器节点、渠道密钥、外观与悬浮球"),
        ).filter { (_, title, desc) ->
            needle.isEmpty() ||
                title.lowercase(Locale.ROOT).contains(needle) ||
                desc.lowercase(Locale.ROOT).contains(needle)
        }
    }

    val matchedThemes = remember(needle) {
        WorkbenchThemeMode.entries.filter { mode ->
            val label = if (mode == WorkbenchThemeMode.Dark) "青松深色" else mode.label
            needle.isEmpty() ||
                label.lowercase(Locale.ROOT).contains(needle) ||
                mode.storageValue.lowercase(Locale.ROOT).contains(needle) ||
                "主题 theme".contains(needle)
        }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth(0.94f)
                .heightIn(max = 620.dp)
                .shadow(20.dp, RoundedCornerShape(18.dp))
                .clip(RoundedCornerShape(18.dp))
                .background(colors.popover)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(18.dp)),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 14.dp, top = 12.dp, end = 10.dp, bottom = 10.dp),
            ) {
                Box(modifier = Modifier.weight(1f)) {
                    SearchField(
                        value = query,
                        onValueChange = { query = it },
                        placeholder = "跳转智能体、功能页面或切换主题…",
                        bordered = true,
                        modifier = Modifier
                            .fillMaxWidth()
                            .focusRequester(focusRequester),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(colors.muted)
                        .bouncyClickable(pressedScale = 0.90f) {
                            haptics.tick()
                            onDismiss()
                        },
                ) {
                    Icon(
                        imageVector = Icons.Filled.Close,
                        contentDescription = "关闭命令面板",
                        tint = colors.foreground,
                        modifier = Modifier.size(16.dp),
                    )
                }
            }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border),
            )
            LazyColumn(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f, fill = false)
                    .padding(horizontal = 10.dp, vertical = 10.dp),
            ) {
                if (matchedAgents.isEmpty() && destinations.isEmpty() && matchedThemes.isEmpty()) {
                    item {
                        EmptyText(text = "没有匹配的命令或成员", color = colors.mutedForeground)
                    }
                }
                if (matchedAgents.isNotEmpty()) {
                    item { PaletteSectionTitle("对话智能体") }
                    items(matchedAgents.take(10), key = { "agent:${it.id}" }) { item ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .bouncyClickable(pressedScale = 0.98f) {
                                    haptics.tick()
                                    onSelectAgent(item.id)
                                    onDismiss()
                                }
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Box {
                                Face(name = displayName(item), seed = item.id, size = 30.dp, fontSize = 12.sp)
                                PulsingStatusDot(
                                    status = item.status,
                                    borderSurface = colors.popover,
                                    size = 9.dp,
                                    modifier = Modifier.align(Alignment.BottomEnd),
                                )
                            }
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = displayName(item),
                                    color = colors.foreground,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                val sub = agentSubtitle(item)
                                if (sub.isNotBlank()) {
                                    Text(
                                        text = sub,
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            if (item.status == "running") {
                                Text(
                                    text = "运行中",
                                    color = colors.statusRunning,
                                    fontSize = 11.sp,
                                )
                            }
                        }
                    }
                }
                if (destinations.isNotEmpty()) {
                    item { PaletteSectionTitle("工作台页面") }
                    items(destinations, key = { "dest:${it.first.name}" }) { (dest, title, desc) ->
                        val iconRes = when (dest) {
                            PaletteDestination.Notices -> R.drawable.ic_lucide_bell
                            PaletteDestination.GlobalBoard -> R.drawable.ic_lucide_layout_grid
                            PaletteDestination.Plugins -> R.drawable.ic_lucide_sparkles
                            PaletteDestination.Contacts -> R.drawable.ic_lucide_users
                            PaletteDestination.Files -> R.drawable.ic_lucide_folder
                            PaletteDestination.Issues -> R.drawable.ic_lucide_circle_dot
                            PaletteDestination.Settings -> R.drawable.ic_lucide_settings
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .bouncyClickable(pressedScale = 0.98f) {
                                    haptics.tick()
                                    onOpenDestination(dest)
                                    onDismiss()
                                }
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(30.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.muted),
                            ) {
                                Icon(
                                    painter = painterResource(iconRes),
                                    contentDescription = null,
                                    tint = colors.foreground,
                                    modifier = Modifier.size(15.dp),
                                )
                            }
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = title,
                                    color = colors.foreground,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Text(
                                    text = desc,
                                    color = colors.mutedForeground,
                                    fontSize = 11.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }
                if (matchedThemes.isNotEmpty()) {
                    item { PaletteSectionTitle("切换主题") }
                    items(matchedThemes, key = { "theme:${it.storageValue}" }) { mode ->
                        val active = mode == themeMode
                        val label = if (mode == WorkbenchThemeMode.Dark) "青松深色" else mode.label
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (active) colors.menuHover else Color.Transparent)
                                .bouncyClickable(pressedScale = 0.98f) {
                                    haptics.tick()
                                    onSelectTheme(mode)
                                    onDismiss()
                                }
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(18.dp)
                                    .clip(CircleShape)
                                    .background(mode.swatchColor?.let { Color(it) } ?: colors.brand)
                                    .border(1.dp, colors.borderAccent, CircleShape),
                            )
                            Text(
                                text = "主题：$label",
                                color = colors.foreground,
                                fontSize = 13.sp,
                                modifier = Modifier.weight(1f),
                            )
                            if (active) {
                                Icon(
                                    imageVector = Icons.Filled.Check,
                                    contentDescription = "当前主题",
                                    tint = colors.brandBright,
                                    modifier = Modifier.size(15.dp),
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PaletteSectionTitle(title: String) {
    val colors = LocalWorkbenchColors.current
    Text(
        text = title,
        color = colors.mutedForeground,
        fontSize = 11.sp,
        fontWeight = FontWeight.SemiBold,
        modifier = Modifier.padding(start = 10.dp, top = 8.dp, bottom = 4.dp),
    )
}
