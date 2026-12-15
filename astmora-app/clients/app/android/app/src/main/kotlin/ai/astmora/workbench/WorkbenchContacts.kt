package ai.astmora.workbench

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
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
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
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
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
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
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

internal data class AgentFact(
    val label: String,
    val value: String = "",
    val items: List<String> = emptyList(),
    val wide: Boolean = false,
)

internal data class AgentSessionInfo(
    val id: String,
    val title: String,
    val status: String,
    val lines: List<Pair<String, String>>,
)

internal data class AgentMemoryItem(
    val summary: String,
    val at: String,
)

internal data class AgentProfileData(
    val title: String,
    val nickname: String = "",
    val name: String = "",
    val roleLine: String,
    val status: String,
    val facts: List<AgentFact>,
    val windows: List<AgentSessionInfo>,
    val memories: List<AgentMemoryItem>,
    val memoryCount: Int,
    val description: String = "",
    val persona: String = "",
    val workflow: String = "",
    val trigger: String = "event_only",
    val plugins: List<String> = emptyList(),
    val ownedProjects: List<String> = emptyList(),
    val hotMemory: String = "",
)

private enum class ProfileTab { Facts, Empower, Sessions, Json, Memory }

private val profileJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

internal fun parseAgentProfileJson(raw: String, fallbackId: String): AgentProfileData? {
    val root = runCatching { profileJson.parseToJsonElement(raw) as? JsonObject }.getOrNull()
        ?: return null
    val agentObj = (root["agent"] as? JsonObject) ?: root
    val id = agentObj.pStr("id").ifBlank { fallbackId }
    val name = agentObj.pStr("name")
    val nickname = agentObj.pStr("nickname").trim()
    val roleEl = agentObj["role"]
    val roleObj = roleEl as? JsonObject
    val roleName = if (roleEl is JsonPrimitive) {
        roleEl.contentOrNull.orEmpty()
    } else {
        roleObj?.pStr("name").orEmpty()
    }
    val roleDescription = roleObj?.pStr("description").orEmpty().ifBlank { agentObj.pStr("description") }
    val instructions = roleObj?.get("instructions").pStringList()
    val title = when {
        nickname.isNotBlank() -> nickname
        name.isNotBlank() && name != id -> name
        roleName.isNotBlank() -> roleName
        name.isNotBlank() -> name
        else -> id
    }
    val status = agentObj.pStr("status").ifBlank { root.pStr("status") }
    val rawSessions = (root["sessions"] as? JsonArray)
        ?: (agentObj["sessions"] as? JsonArray)
        ?: (root["windows"] as? JsonArray)
        ?: (agentObj["windows"] as? JsonArray)
    val defaultAcpAgent = extractAcpAgentFromEngine(agentObj["engine"])
    val windows = rawSessions.orEmpty().mapNotNull { el ->
        val obj = el as? JsonObject ?: return@mapNotNull null
        val wid = obj.pStr("id")
        if (wid.isBlank()) return@mapNotNull null
        val goalEl = obj["goal"]
        val goalObj = goalEl as? JsonObject
        val goalStr = (goalEl as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim().orEmpty()
        val tasks = (obj["tasks"] as? JsonArray)?.size ?: 0
        val lines = buildList {
            obj.pStr("place").takeIf { it.isNotBlank() }?.let { add("位置" to profilePlaceLabel(it)) }
            obj.pStr("kind").takeIf { it.isNotBlank() }?.let { add("类型" to it) }
            obj.pStr("project").takeIf { it.isNotBlank() }?.let { add("项目" to it) }
            goalStr.takeIf { it.isNotBlank() }?.let { add("目标" to it) }
            goalObj?.pStr("text")?.takeIf { it.isNotBlank() }?.let { add("目标" to it) }
            goalObj?.pStr("expected")?.takeIf { it.isNotBlank() }?.let { add("预期" to it) }
            if (tasks > 0) add("任务" to "$tasks 个")
            obj.pStr("parent_window_id").ifBlank { obj.pStr("parent_session_id") }
                .takeIf { it.isNotBlank() }?.let { add("上级" to it) }
            obj.pStr("work_client").takeIf { it.isNotBlank() }?.let { add("客户端" to it) }
            val acpAgent = obj.pStr("acp_agent")
                .ifBlank { extractAcpAgentFromEngine(obj["engine"]) }
                .ifBlank { if (wid == "main") defaultAcpAgent else "" }
            if (acpAgent.isNotBlank()) {
                val suffix = listOf(obj.pStr("acp_mode"), obj.pStr("acp_model"))
                    .filter { it.isNotBlank() }
                    .joinToString(" · ")
                add("引擎" to if (suffix.isNotBlank()) "ACP · $acpAgent ($suffix)" else "ACP · $acpAgent")
            }
            obj.pStr("created_at").takeIf { it.isNotBlank() }?.let { add("创建" to formatProfileTime(it)) }
            obj.pStr("closed_at").takeIf { it.isNotBlank() }?.let { add("关闭" to formatProfileTime(it)) }
        }
        AgentSessionInfo(
            id = wid,
            title = obj.pStr("title").trim().ifBlank { goalStr }.ifBlank { goalObj?.pStr("text").orEmpty().trim() },
            status = obj.pStr("status"),
            lines = lines,
        )
    }

    val memoryArray = ((root["memory"] as? JsonObject)?.get("items") as? JsonArray).orEmpty()
    val parsedMemories = memoryArray.mapNotNull { el ->
        val entry = el as? JsonObject ?: return@mapNotNull null
        val summary = entry.pStr("summary").trim().take(400)
        if (summary.isBlank()) return@mapNotNull null
        val at = entry.pStr("created_at").ifBlank { entry.pStr("updated_at") }
        AgentMemoryItem(summary = summary, at = at)
    }
    val hotMemory = root.pStr("hot_memory").trim()
    val memories = parsedMemories

    val plugins = agentObj["plugins"].pStringList()
    val skills = (agentObj["skills"] ?: agentObj["granted_skills"] ?: agentObj["extra_skills"]).pStringList()
    val projects = agentObj["owned_projects"].pStringList()
    val guides = agentObj["guide_ids"].pStringList()
    val reminders = (agentObj["reminders"] as? JsonArray)?.size ?: 0
    val coordinatorOn = (agentObj["coordinator_enabled"] as? JsonPrimitive)?.booleanOrNull == true
    val persona = agentObj.pStr("persona")
    val workflow = agentObj.pStr("workflow")
    val trigger = agentObj.pStr("trigger")
    val facts = listOf(
        AgentFact("编号", id),
        AgentFact("昵称", nickname),
        AgentFact("原名", if (nickname.isNotBlank() && name.isNotBlank() && name != nickname) name else ""),
        AgentFact("角色", roleName),
        AgentFact("人格", persona),
        AgentFact("工作流", workflow),
        AgentFact("触发", trigger),
        AgentFact("引擎", if (defaultAcpAgent.isNotBlank()) "ACP · $defaultAcpAgent" else ""),
        AgentFact("模型", agentObj.pStr("model")),
        AgentFact("思考", profileEffortLabel(agentObj.pStr("reasoning_effort"))),
        AgentFact("状态", profileStatusLabel(status)),
        AgentFact("分类", agentObj.pStr("category")),
        AgentFact("更新", formatProfileTime(agentObj.pStr("updated_at"))),
        AgentFact("主控", if (coordinatorOn) "开着" else ""),
        AgentFact("提醒", if (reminders > 0) "$reminders 条" else ""),
        AgentFact("工作区", agentObj.pStr("workspace").substringAfter("workspace/", agentObj.pStr("workspace")), wide = true),
        AgentFact("说明", roleDescription, wide = true),
        AgentFact("职责", instructions.joinToString("\n"), wide = true),
        AgentFact("项目", items = projects, wide = true),
        AgentFact("插件", items = plugins, wide = true),
        AgentFact("技能", items = skills, wide = true),
        AgentFact("指南", items = guides, wide = true),
    ).filter { it.value.isNotBlank() || it.items.isNotEmpty() }

    val roleLine = if (roleName.isNotBlank() && roleName != title) {
        roleName
    } else if (roleDescription.isNotBlank()) {
        roleDescription
    } else {
        profileStatusLabel(status)
    }

    return AgentProfileData(
        title = title,
        nickname = nickname,
        name = name,
        roleLine = roleLine,
        status = status,
        facts = facts,
        windows = windows,
        memories = memories.take(8),
        memoryCount = if (memoryArray.isNotEmpty()) memoryArray.size else if (hotMemory.isNotBlank()) 1 else 0,
        description = roleDescription,
        persona = persona,
        workflow = workflow,
        trigger = trigger.ifBlank { "event_only" },
        plugins = plugins,
        ownedProjects = projects,
        hotMemory = hotMemory,
    )
}

private enum class ContactFilter { All, Core, Specialists, Running }

internal fun isCoreAssistantAgent(agent: AgentSummary): Boolean {
    return agent.id == "intelligence-hub" ||
        agent.id == "personal-assistant" ||
        agent.coordinatorEnabled ||
        agent.name.contains("中枢") ||
        agent.name.contains("助理") ||
        agent.role.contains("助理")
}

@Composable
internal fun ContactsScreen(
    agents: List<AgentSummary>,
    chatOpen: Boolean = false,
    openCapabilitiesTrigger: Boolean = false,
    onClearOpenCapabilitiesTrigger: () -> Unit = {},
    onRefresh: (suspend () -> Unit)? = null,
    onOpenAgent: (String, String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var selectedProfileId by remember { mutableStateOf("") }
    var capabilitiesOpen by remember { mutableStateOf(false) }
    var createOpen by remember { mutableStateOf(false) }
    val haptics = rememberWorkbenchHaptics()

    LaunchedEffect(openCapabilitiesTrigger) {
        if (openCapabilitiesTrigger) {
            capabilitiesOpen = true
            selectedProfileId = ""
            onClearOpenCapabilitiesTrigger()
        }
    }

    BackHandler(enabled = selectedProfileId.isNotBlank() || capabilitiesOpen) {
        haptics.tick()
        if (selectedProfileId.isNotBlank()) {
            selectedProfileId = ""
        } else {
            capabilitiesOpen = false
        }
    }

    AnimatedContent(
        targetState = capabilitiesOpen,
        transitionSpec = {
            if (targetState) {
                (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeIn(tween(180))) togetherWith
                    (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeOut(tween(140)))
            } else {
                (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeIn(tween(180))) togetherWith
                    (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeOut(tween(140)))
            }
        },
        label = "contacts-capabilities-nav",
    ) { showCapabilities ->
        if (showCapabilities) {
            CapabilityCenterScreen(
                existingAgentIds = agents.map { it.id }.toSet(),
                onBack = {
                    haptics.tick()
                    capabilitiesOpen = false
                },
                onSpawnedAgent = { newAgentId ->
                    capabilitiesOpen = false
                    scope.launch { onRefresh?.invoke() }
                    onOpenAgent(newAgentId, "main")
                },
            )
        } else {
            AnimatedContent(
                targetState = selectedProfileId,
                transitionSpec = {
                    if (targetState.isNotBlank()) {
                        (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeIn(tween(180))) togetherWith
                            (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeOut(tween(140)))
                    } else {
                        (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeIn(tween(180))) togetherWith
                            (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeOut(tween(140)))
                    }
                },
                label = "contacts-nav",
            ) { profileId ->
                if (profileId.isNotBlank()) {
                    val listed = agents.firstOrNull { it.id == profileId }
                    ContactProfileView(
                        agentId = profileId,
                        listed = listed,
                        onBack = {
                            haptics.tick()
                            selectedProfileId = ""
                        },
                        onMutated = { scope.launch { onRefresh?.invoke() } },
                        onRetired = {
                            selectedProfileId = ""
                            scope.launch { onRefresh?.invoke() }
                        },
                        onMessage = { windowId -> onOpenAgent(profileId, windowId) },
                    )
                } else {
                    ContactListView(
                        agents = agents,
                        searchEnabled = !chatOpen,
                        onRefresh = onRefresh,
                        onOpenCapabilities = {
                            haptics.tick()
                            capabilitiesOpen = true
                        },
                        onOpenCreate = {
                            haptics.tick()
                            createOpen = true
                        },
                        onSelectProfile = {
                            haptics.tick()
                            selectedProfileId = it
                        },
                        onMessage = { agentId -> onOpenAgent(agentId, "") },
                    )
                }
            }
        }
    }

    if (createOpen) {
        CreateAgentDialog(
            onDismiss = { createOpen = false },
            onCreated = { created ->
                createOpen = false
                scope.launch { onRefresh?.invoke() }
                selectedProfileId = created.id
            },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ContactListView(
    agents: List<AgentSummary>,
    searchEnabled: Boolean,
    onRefresh: (suspend () -> Unit)? = null,
    onOpenCapabilities: () -> Unit = {},
    onOpenCreate: () -> Unit = {},
    onSelectProfile: (String) -> Unit,
    onMessage: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var query by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf(ContactFilter.All) }
    var refreshing by remember { mutableStateOf(false) }
    var spinCount by remember { mutableIntStateOf(0) }
    val refreshAngle by animateFloatAsState(
        targetValue = spinCount * 360f,
        animationSpec = tween(durationMillis = 560),
        label = "contacts-refresh-spin",
    )

    val sorted = sortAgents(agents)
    val coreTotal = sorted.count(::isCoreAssistantAgent)
    val specialistTotal = sorted.size - coreTotal
    val runningTotal = sorted.count { it.status == "running" }

    val visible = sorted.filter { agent ->
        val needle = query.trim().lowercase(Locale.getDefault())
        val matchesQuery = needle.isBlank() || listOf(
            displayName(agent),
            agent.nickname,
            agent.name,
            agent.role,
            agent.id,
            agent.model,
        )
            .joinToString(" ")
            .lowercase(Locale.getDefault())
            .contains(needle)
        val matchesFilter = when (filter) {
            ContactFilter.All -> true
            ContactFilter.Core -> isCoreAssistantAgent(agent)
            ContactFilter.Specialists -> !isCoreAssistantAgent(agent)
            ContactFilter.Running -> agent.status == "running"
        }
        matchesQuery && matchesFilter
    }
    val splitGroups = filter == ContactFilter.All && query.isBlank()
    val coreVisible = if (splitGroups) visible.filter(::isCoreAssistantAgent) else emptyList()
    val specialistVisible = if (splitGroups) visible.filterNot(::isCoreAssistantAgent) else emptyList()
    val showSections = splitGroups && coreVisible.isNotEmpty() && specialistVisible.isNotEmpty()

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            title = "通讯录",
            subtitle = if (runningTotal > 0) {
                "$runningTotal 位工作中 · 共 ${agents.size} 位成员"
            } else {
                "工作台智能体与能力档案"
            },
            actions = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .clip(RoundedCornerShape(9.dp))
                            .background(colors.brand)
                            .bouncyClickable(pressedScale = 0.94f, onClick = onOpenCreate)
                            .padding(horizontal = 9.dp, vertical = 6.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_plus),
                            contentDescription = "新建智能体",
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
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .clip(RoundedCornerShape(9.dp))
                            .background(colors.brand.copy(alpha = 0.12f))
                            .border(1.dp, colors.brandBright.copy(alpha = 0.32f), RoundedCornerShape(9.dp))
                            .bouncyClickable(pressedScale = 0.94f, onClick = onOpenCapabilities)
                            .padding(horizontal = 9.dp, vertical = 6.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_sparkles),
                            contentDescription = "能力中心",
                            tint = colors.brandBright,
                            modifier = Modifier.size(13.5.dp),
                        )
                        Text(
                            text = "能力",
                            color = colors.brandBright,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                    if (onRefresh != null) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .background(colors.muted.copy(alpha = 0.72f))
                                .bouncyClickable(enabled = !refreshing, pressedScale = 0.90f) {
                                    haptics.tick()
                                    spinCount += 1
                                    refreshing = true
                                    scope.launch {
                                        try {
                                            onRefresh()
                                        } finally {
                                            refreshing = false
                                        }
                                    }
                                },
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                                contentDescription = "刷新通讯录",
                                tint = if (refreshing) colors.brandBright else colors.foreground,
                                modifier = Modifier
                                    .size(16.dp)
                                    .graphicsLayer { rotationZ = refreshAngle },
                            )
                        }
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
                placeholder = "搜索姓名、编号、角色或模型",
                enabled = searchEnabled,
                bordered = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }
        if (agents.isNotEmpty()) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            ) {
                AnimatedFilterChip(
                    label = "全部",
                    count = agents.size,
                    selected = filter == ContactFilter.All,
                ) { filter = ContactFilter.All }
                AnimatedFilterChip(
                    label = "核心助理",
                    count = coreTotal,
                    selected = filter == ContactFilter.Core,
                ) { filter = ContactFilter.Core }
                AnimatedFilterChip(
                    label = "专业成员",
                    count = specialistTotal,
                    selected = filter == ContactFilter.Specialists,
                ) { filter = ContactFilter.Specialists }
                AnimatedFilterChip(
                    label = "工作中",
                    count = runningTotal,
                    selected = filter == ContactFilter.Running,
                    highlightDot = if (runningTotal > 0) colors.statusRunning else null,
                ) { filter = ContactFilter.Running }
            }
        }
        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = {
                if (onRefresh != null && !refreshing) {
                    haptics.tick()
                    spinCount += 1
                    refreshing = true
                    scope.launch {
                        try {
                            onRefresh()
                        } finally {
                            refreshing = false
                        }
                    }
                }
            },
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(start = 12.dp, top = 4.dp, end = 12.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (visible.isEmpty()) {
                item(key = "contacts-empty") {
                    ContactEmptyCard(
                        title = if (filter == ContactFilter.Running) "当前没有正在工作的成员" else "没有匹配的智能体",
                        subtitle = if (query.isNotBlank()) "换个姓名、编号或模型关键词试试。" else "切换到「全部」浏览所有工作台成员。",
                    )
                }
            } else if (showSections) {
                item(key = "contacts-group-core") {
                    Box(modifier = Modifier.animateItem()) {
                        ContactDirectoryCard(
                            heading = "核心中枢与助理",
                            agents = coreVisible,
                            onSelectProfile = onSelectProfile,
                            onMessage = onMessage,
                        )
                    }
                }
                item(key = "contacts-group-specialists") {
                    Box(modifier = Modifier.animateItem()) {
                        ContactDirectoryCard(
                            heading = "专业成员",
                            agents = specialistVisible,
                            onSelectProfile = onSelectProfile,
                            onMessage = onMessage,
                        )
                    }
                }
            } else {
                item(key = "contacts-group-filtered") {
                    Box(modifier = Modifier.animateItem()) {
                        ContactDirectoryCard(
                            heading = when (filter) {
                                ContactFilter.Core -> "核心中枢与助理"
                                ContactFilter.Specialists -> "专业成员"
                                ContactFilter.Running -> "工作中成员"
                                ContactFilter.All -> ""
                            },
                            agents = visible,
                            onSelectProfile = onSelectProfile,
                            onMessage = onMessage,
                        )
                    }
                }
            }
        }
        }
    }
}

@Composable
private fun ContactDirectoryCard(
    heading: String,
    agents: List<AgentSummary>,
    onSelectProfile: (String) -> Unit,
    onMessage: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (heading.isNotBlank()) {
            Text(
                text = heading,
                color = colors.mutedForeground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier.padding(horizontal = 4.dp),
            )
        }
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp)),
        ) {
            agents.forEachIndexed { index, agent ->
                ContactRow(
                    agent = agent,
                    onSelect = { onSelectProfile(agent.id) },
                    onMessage = { onMessage(agent.id) },
                )
                if (index < agents.lastIndex) {
                    Box(
                        modifier = Modifier
                            .padding(start = 70.dp, end = 14.dp)
                            .fillMaxWidth()
                            .height(1.dp)
                            .background(colors.border.copy(alpha = 0.58f)),
                    )
                }
            }
        }
    }
}

@Composable
private fun ContactEmptyCard(
    title: String,
    subtitle: String,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 28.dp, horizontal = 20.dp)
            .clip(RoundedCornerShape(14.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
            .padding(horizontal = 20.dp, vertical = 24.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(44.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(colors.muted),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_users),
                contentDescription = null,
                tint = colors.mutedForeground,
                modifier = Modifier.size(20.dp),
            )
        }
        Text(
            text = title,
            color = colors.foreground,
            fontSize = 14.5.sp,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
        )
        Text(
            text = subtitle,
            color = colors.mutedForeground,
            fontSize = 12.5.sp,
            textAlign = TextAlign.Center,
            lineHeight = 18.sp,
        )
    }
}

@Composable
private fun ContactRow(
    agent: AgentSummary,
    onSelect: () -> Unit,
    onMessage: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val title = displayName(agent)
    val role = agentSubtitle(agent).ifBlank {
        when (agent.status) {
            "running" -> "正在忙"
            "failed" -> "出错了"
            else -> "待命"
        }
    }
    val modelShort = agent.model.substringAfterLast('/').trim()
    val metaLine = buildList {
        add(role)
        if (modelShort.isNotBlank()) add(modelShort)
        if (agent.windows.size > 1) add("${agent.windows.size} 会话")
    }.joinToString(" · ")

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .bouncyClickable(pressedScale = 0.985f, onClick = onSelect)
            .padding(horizontal = 14.dp, vertical = 12.dp),
    ) {
        Box {
            Face(name = title, seed = agent.id, size = 44.dp, fontSize = 15.sp)
            PulsingStatusDot(
                status = agent.status,
                borderSurface = colors.card,
                size = 11.dp,
                showIdle = true,
                modifier = Modifier.align(Alignment.BottomEnd),
            )
        }
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(horizontal = 12.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = title,
                    color = colors.foreground,
                    fontSize = 15.sp,
                    lineHeight = 20.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (agent.id == "intelligence-hub" || agent.coordinatorEnabled) {
                    Text(
                        text = "主控",
                        color = colors.brandBright,
                        fontSize = 10.sp,
                        lineHeight = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.brand.copy(alpha = 0.14f))
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
            Text(
                text = metaLine,
                color = colors.mutedForeground,
                fontSize = 12.sp,
                lineHeight = 17.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 3.dp),
            )
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .height(30.dp)
                .clip(RoundedCornerShape(8.dp))
                .background(colors.muted)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(8.dp))
                .bouncyClickable(pressedScale = 0.93f) {
                    haptics.tick()
                    onMessage()
                }
                .padding(horizontal = 10.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_message_square),
                contentDescription = null,
                tint = colors.foreground,
                modifier = Modifier.size(12.dp),
            )
            Text(
                text = "发消息",
                color = colors.foreground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
            )
        }
        Spacer(modifier = Modifier.width(6.dp))
        Icon(
            painter = painterResource(R.drawable.ic_lucide_chevron_right),
            contentDescription = null,
            tint = colors.mutedForeground.copy(alpha = 0.6f),
            modifier = Modifier.size(15.dp),
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ContactProfileView(
    agentId: String,
    listed: AgentSummary?,
    onBack: () -> Unit,
    onMutated: () -> Unit = {},
    onRetired: () -> Unit = {},
    onMessage: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val copyText = rememberCopyTextAction()
    var tab by remember(agentId) { mutableStateOf(ProfileTab.Facts) }
    var docLoading by remember(agentId) { mutableStateOf(true) }
    var docError by remember(agentId) { mutableStateOf("") }
    var profile by remember(agentId) { mutableStateOf<AgentProfileData?>(null) }
    var defLoading by remember(agentId) { mutableStateOf(false) }
    var defError by remember(agentId) { mutableStateOf("") }
    var defText by remember(agentId) { mutableStateOf<String?>(null) }
    var copiedJson by remember { mutableStateOf(false) }
    var allPlugins by remember(agentId) { mutableStateOf<List<InstalledPluginItem>>(emptyList()) }
    var hotMemoryDraft by remember(agentId) { mutableStateOf("") }
    var editingHotMemory by remember(agentId) { mutableStateOf(false) }
    var savingHotMemory by remember(agentId) { mutableStateOf(false) }
    var memoryFeedback by remember(agentId) { mutableStateOf("") }

    suspend fun reloadProfile() {
        docLoading = true
        docError = ""
        WorkbenchApi.agentDocument(agentId).fold(
            onSuccess = { raw ->
                profile = parseAgentProfileJson(raw, agentId)
                if (profile == null) docError = "资料格式没有认出来"
            },
            onFailure = { err ->
                docError = err.message ?: "这个人没有读到"
            },
        )
        docLoading = false
    }

    LaunchedEffect(agentId) {
        reloadProfile()
        WorkbenchApi.listPlugins().onSuccess { catalog ->
            allPlugins = catalog.plugins.filter { it.enabled }
        }
        WorkbenchApi.getHotMemory("agent:$agentId").onSuccess { hot ->
            hotMemoryDraft = hot.content
        }
    }

    LaunchedEffect(agentId, tab) {
        if (tab != ProfileTab.Json || defText != null) return@LaunchedEffect
        defLoading = true
        defError = ""
        WorkbenchApi.agentDefinition(agentId).fold(
            onSuccess = { defText = it },
            onFailure = { defError = it.message ?: "agent.json 没有读到" },
        )
        defLoading = false
    }

    LaunchedEffect(copiedJson) {
        if (copiedJson) {
            delay(1600)
            copiedJson = false
        }
    }

    val haptics = rememberWorkbenchHaptics()
    val darkTheme = colors.background.luminance() <= 0.5f
    var copiedId by remember(agentId) { mutableStateOf(false) }

    LaunchedEffect(copiedId) {
        if (copiedId) {
            delay(1500)
            copiedId = false
        }
    }

    val title = profile?.title ?: listed?.let(::displayName) ?: agentId
    val subtitleText = profile?.roleLine ?: listed?.let(::agentSubtitle) ?: "智能体"
    val currentStatus = profile?.status?.ifBlank { null } ?: listed?.status.orEmpty()
    val tabs = buildList {
        add(ProfileTab.Facts to "资料")
        add(ProfileTab.Empower to "配置")
        add(ProfileTab.Sessions to (profile?.let { "会话 ${it.windows.size}" } ?: "会话"))
        add(ProfileTab.Json to "agent.json")
        val memCount = profile?.memoryCount ?: 0
        add(ProfileTab.Memory to if (memCount > 0) "记忆 $memCount" else "记忆")
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            surface = colors.background,
            bottomBorder = true,
            navigation = {
                IconButton(
                    tint = colors.foreground,
                    onClick = onBack,
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回通讯录",
                        tint = colors.foreground,
                        modifier = Modifier.size(19.dp),
                    )
                }
            },
            title = title,
            subtitle = "@$agentId",
            actions = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .height(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand)
                        .bouncyClickable(pressedScale = 0.93f) {
                            haptics.tick()
                            onMessage("")
                        }
                        .padding(horizontal = 11.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_message_square),
                        contentDescription = null,
                        tint = colors.onBrand,
                        modifier = Modifier.size(13.dp),
                    )
                    Text(
                        text = "发消息",
                        color = colors.onBrand,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            },
        )
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 14.dp, top = 12.dp, end = 14.dp, bottom = 10.dp),
        ) {
            ProfileHeroCard(
                agentId = agentId,
                title = title,
                roleLine = subtitleText,
                status = currentStatus,
                model = listed?.model.orEmpty(),
                effort = listed?.reasoningEffort.orEmpty(),
                coordinatorEnabled = listed?.coordinatorEnabled == true,
                windowCount = profile?.windows?.size ?: listed?.windows?.size ?: 0,
                copiedId = copiedId,
                onCopyId = {
                    haptics.tick()
                    copyText(agentId)
                    copiedId = true
                },
            )
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 2.dp)
                .clip(RoundedCornerShape(11.dp))
                .background(colors.muted.copy(alpha = 0.72f))
                .padding(3.dp)
                .horizontalScroll(rememberScrollState()),
        ) {
            tabs.forEach { (id, label) ->
                val selected = tab == id
                val chipBg by animateColorAsState(
                    targetValue = if (selected) colors.card else Color.Transparent,
                    animationSpec = tween(durationMillis = 160),
                    label = "profile-tab-bg",
                )
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(32.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(chipBg)
                        .bouncyClickable(pressedScale = 0.96f) {
                            haptics.tick()
                            tab = id
                        }
                        .padding(horizontal = 12.dp),
                ) {
                    Text(
                        text = label,
                        color = if (selected) colors.foreground else colors.mutedForeground,
                        fontSize = 12.5.sp,
                        fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                    )
                }
            }
        }
        Spacer(modifier = Modifier.height(8.dp))
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(1.dp)
                .background(colors.border),
        )

        AnimatedContent(
            targetState = tab,
            transitionSpec = {
                val forward = targetState.ordinal > initialState.ordinal
                val spec = spring<androidx.compose.ui.unit.IntOffset>(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                )
                if (forward) {
                    (slideInHorizontally(spec) { (it * 0.16f).toInt() } + fadeIn(tween(160))) togetherWith
                        (slideOutHorizontally(spec) { -(it * 0.12f).toInt() } + fadeOut(tween(110)))
                } else {
                    (slideInHorizontally(spec) { -(it * 0.16f).toInt() } + fadeIn(tween(160))) togetherWith
                        (slideOutHorizontally(spec) { (it * 0.12f).toInt() } + fadeOut(tween(110)))
                }
            },
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            label = "profile-tab-content",
        ) { activeTab ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (activeTab != ProfileTab.Json && docLoading) {
                    ShimmerSkeletonRows(count = 4, chatMode = false)
                } else if (activeTab != ProfileTab.Json && docError.isNotBlank()) {
                    EmptyText(docError, colors.destructive)
                } else when (activeTab) {
                ProfileTab.Facts -> {
                    val data = profile
                    if (data != null) {
                        val compact = data.facts.filter { !it.wide && it.items.isEmpty() }
                        val wide = data.facts.filter { it.wide || it.items.isNotEmpty() }
                        if (compact.isNotEmpty()) {
                            CardShell {
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(12.dp),
                                    modifier = Modifier.padding(14.dp),
                                ) {
                                    compact.chunked(2).forEach { pair ->
                                        Row(
                                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            pair.forEach { fact ->
                                                Column(modifier = Modifier.weight(1f)) {
                                                    Text(
                                                        text = fact.label,
                                                        color = colors.mutedForeground,
                                                        fontSize = 11.sp,
                                                    )
                                                    Text(
                                                        text = fact.value,
                                                        color = colors.foreground,
                                                        fontSize = 13.5.sp,
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                        modifier = Modifier.padding(top = 2.dp),
                                                    )
                                                }
                                            }
                                            if (pair.size == 1) Spacer(modifier = Modifier.weight(1f))
                                        }
                                    }
                                }
                            }
                        }
                        wide.forEach { fact ->
                            CardShell {
                                Column(modifier = Modifier.padding(14.dp)) {
                                    Text(
                                        text = fact.label,
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                    )
                                    if (fact.items.isNotEmpty()) {
                                        FlowRow(
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                            verticalArrangement = Arrangement.spacedBy(6.dp),
                                            modifier = Modifier.padding(top = 8.dp),
                                        ) {
                                            fact.items.forEach { tag ->
                                                Text(
                                                    text = tag,
                                                    color = colors.foreground,
                                                    fontFamily = FontFamily.Monospace,
                                                    fontSize = 12.sp,
                                                    modifier = Modifier
                                                        .clip(RoundedCornerShape(6.dp))
                                                        .background(colors.muted)
                                                        .padding(horizontal = 8.dp, vertical = 3.dp),
                                                )
                                            }
                                        }
                                    } else {
                                        Text(
                                            text = fact.value,
                                            color = colors.foreground,
                                            fontSize = 13.5.sp,
                                            lineHeight = 20.sp,
                                            modifier = Modifier.padding(top = 4.dp),
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                ProfileTab.Empower -> {
                    val data = profile
                    if (data != null) {
                        AgentEmpowerEditorCard(
                            agentId = agentId,
                            profile = data,
                            availablePlugins = allPlugins,
                            onSaved = {
                                defText = null
                                onMutated()
                                scope.launch { reloadProfile() }
                            },
                            onRetired = onRetired,
                        )
                    }
                }

                ProfileTab.Sessions -> {
                    val windows = profile?.windows.orEmpty()
                    if (windows.isEmpty()) {
                        EmptyText("还没有会话。", colors.mutedForeground)
                    } else {
                        CardShell {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                windows.forEachIndexed { index, window ->
                                    val isMain = isMainSessionId(agentId, window.id)
                                    val label = sessionLabel(
                                        agentId,
                                        window.id,
                                        if (window.title.isNotBlank()) mapOf(window.id to window.title) else emptyMap(),
                                    )
                                    val dotColor = when (window.status) {
                                        "running" -> colors.statusRunning
                                        "failed" -> colors.destructive
                                        "closed" -> colors.extraMuted
                                        else -> colors.statusOnline
                                    }
                                    Column(modifier = Modifier.padding(14.dp)) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            Box(
                                                modifier = Modifier
                                                    .size(8.dp)
                                                    .clip(CircleShape)
                                                    .background(dotColor),
                                            )
                                            Column(modifier = Modifier.weight(1f)) {
                                                Text(
                                                    text = if (isMain) "$label · 默认" else label,
                                                    color = colors.foreground,
                                                    fontSize = 14.sp,
                                                    fontWeight = FontWeight.Medium,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                                Text(
                                                    text = listOf(window.id, profileStatusLabel(window.status))
                                                        .filter { it.isNotBlank() }
                                                        .joinToString(" · "),
                                                    color = colors.mutedForeground,
                                                    fontFamily = FontFamily.Monospace,
                                                    fontSize = 11.sp,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                            }
                                            Box(
                                                contentAlignment = Alignment.Center,
                                                modifier = Modifier
                                                    .height(28.dp)
                                                    .clip(RoundedCornerShape(7.dp))
                                                    .background(colors.muted)
                                                    .border(1.dp, colors.borderAccent, RoundedCornerShape(7.dp))
                                                    .bouncyClickable(pressedScale = 0.93f) {
                                                        haptics.tick()
                                                        onMessage(window.id)
                                                    }
                                                    .padding(horizontal = 10.dp),
                                            ) {
                                                Text(
                                                    text = "发消息",
                                                    color = colors.foreground,
                                                    fontSize = 12.sp,
                                                    fontWeight = FontWeight.Medium,
                                                )
                                            }
                                        }
                                        window.lines.forEach { (k, v) ->
                                            Row(
                                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                                modifier = Modifier.padding(top = 6.dp),
                                            ) {
                                                Text(
                                                    text = k,
                                                    color = colors.mutedForeground,
                                                    fontSize = 12.sp,
                                                )
                                                Text(
                                                    text = v,
                                                    color = colors.foreground,
                                                    fontSize = 12.sp,
                                                    modifier = Modifier.weight(1f),
                                                )
                                            }
                                        }
                                    }
                                    if (index < windows.lastIndex) {
                                        Box(
                                            modifier = Modifier
                                                .padding(horizontal = 14.dp)
                                                .fillMaxWidth()
                                                .height(1.dp)
                                                .background(colors.border.copy(alpha = 0.6f)),
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                ProfileTab.Json -> {
                    when {
                        defLoading -> ShimmerSkeletonRows(count = 4, chatMode = false)
                        defError.isNotBlank() -> EmptyText(defError, colors.destructive)
                        defText != null -> {
                            val rawText = defText!!
                            val rendered = if (rawText.length > 200_000) {
                                "这份 JSON 大约 ${(rawText.length + 1023) / 1024} KB，页面里不展开。可以复制。"
                            } else {
                                rawText
                            }
                            val highlightedJson = remember(rendered, darkTheme) {
                                if (rendered.length <= 40_000) {
                                    highlightCodeSyntax(rendered, language = "json", dark = darkTheme)
                                } else {
                                    null
                                }
                            }
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(colors.codeBg)
                                    .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .background(colors.muted.copy(alpha = 0.65f))
                                        .padding(horizontal = 12.dp, vertical = 8.dp),
                                ) {
                                    Text(
                                        text = "agent.json · ${rawText.lines().size} 行",
                                        color = colors.mutedForeground,
                                        fontFamily = FontFamily.Monospace,
                                        fontSize = 11.5.sp,
                                        modifier = Modifier.weight(1f),
                                    )
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .height(26.dp)
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(colors.card)
                                            .border(1.dp, colors.borderAccent, RoundedCornerShape(6.dp))
                                            .bouncyClickable(pressedScale = 0.93f) {
                                                haptics.tick()
                                                copyText(rawText)
                                                copiedJson = true
                                            }
                                            .padding(horizontal = 9.dp),
                                    ) {
                                        Text(
                                            text = if (copiedJson) "已复制" else "复制",
                                            color = if (copiedJson) colors.brandBright else colors.foreground,
                                            fontSize = 11.5.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                    }
                                }
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .height(1.dp)
                                        .background(colors.border),
                                )
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 180.dp)
                                        .horizontalScroll(rememberScrollState())
                                        .padding(12.dp),
                                ) {
                                    if (highlightedJson != null) {
                                        Text(
                                            text = highlightedJson,
                                            color = colors.foreground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 12.sp,
                                            lineHeight = 18.sp,
                                        )
                                    } else {
                                        Text(
                                            text = rendered,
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

                ProfileTab.Memory -> {
                    CardShell {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.padding(14.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = "热记忆 (MEMORY.md)",
                                    color = colors.foreground,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    if (editingHotMemory) {
                                        TextButton("取消", enabled = !savingHotMemory) {
                                            editingHotMemory = false
                                        }
                                        SmallButton(if (savingHotMemory) "保存中…" else "保存", enabled = !savingHotMemory) {
                                            haptics.tick()
                                            savingHotMemory = true
                                            memoryFeedback = ""
                                            scope.launch {
                                                WorkbenchApi.saveHotMemory("agent:$agentId", hotMemoryDraft).fold(
                                                    onSuccess = {
                                                        editingHotMemory = false
                                                        memoryFeedback = "热记忆已保存"
                                                        reloadProfile()
                                                    },
                                                    onFailure = { err ->
                                                        memoryFeedback = err.message ?: "热记忆保存失败"
                                                    },
                                                )
                                                savingHotMemory = false
                                            }
                                        }
                                    } else {
                                        SmallButton("编辑", enabled = true) {
                                            haptics.tick()
                                            editingHotMemory = true
                                        }
                                    }
                                }
                            }
                            if (memoryFeedback.isNotBlank()) {
                                Text(
                                    text = memoryFeedback,
                                    color = if (memoryFeedback.contains("失败")) colors.destructive else colors.statusOnline,
                                    fontSize = 12.sp,
                                )
                            }
                            if (editingHotMemory) {
                                BasicTextField(
                                    value = hotMemoryDraft,
                                    onValueChange = { hotMemoryDraft = it },
                                    textStyle = TextStyle(
                                        color = colors.foreground,
                                        fontFamily = FontFamily.Monospace,
                                        fontSize = 12.sp,
                                        lineHeight = 18.sp,
                                    ),
                                    cursorBrush = SolidColor(colors.brandBright),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 140.dp, max = 320.dp)
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.codeBg)
                                        .border(1.dp, colors.brandBright.copy(alpha = 0.5f), RoundedCornerShape(8.dp))
                                        .padding(10.dp),
                                )
                            } else {
                                val memoryBody = hotMemoryDraft.ifBlank { profile?.hotMemory.orEmpty() }
                                if (memoryBody.isNotBlank()) {
                                    MarkdownText(
                                        text = memoryBody,
                                        color = colors.foreground,
                                    )
                                } else {
                                    Text(
                                        text = "暂无热记忆内容，点击「编辑」可写入长期偏好与经验。",
                                        color = colors.mutedForeground,
                                        fontSize = 12.5.sp,
                                        lineHeight = 19.sp,
                                    )
                                }
                            }
                        }
                    }
                    val memories = profile?.memories.orEmpty()
                    memories.forEach { item ->
                        CardShell {
                            Column(modifier = Modifier.padding(14.dp)) {
                                MarkdownText(
                                    text = item.summary,
                                    color = colors.foreground,
                                )
                                if (item.at.isNotBlank()) {
                                    Text(
                                        text = formatProfileTime(item.at),
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                        modifier = Modifier.padding(top = 6.dp),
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

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ProfileHeroCard(
    agentId: String,
    title: String,
    roleLine: String,
    status: String,
    model: String,
    effort: String,
    coordinatorEnabled: Boolean,
    windowCount: Int,
    copiedId: Boolean,
    onCopyId: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val statusText = profileStatusLabel(status).ifBlank { "待命" }
    val statusColor = when (status) {
        "running" -> colors.statusRunning
        "failed" -> colors.destructive
        else -> colors.statusOnline
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
            .padding(14.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box {
                Face(name = title, seed = agentId, size = 52.dp, fontSize = 18.sp)
                PulsingStatusDot(
                    status = status,
                    borderSurface = colors.card,
                    size = 13.dp,
                    showIdle = true,
                    modifier = Modifier.align(Alignment.BottomEnd),
                )
            }
            Column(
                verticalArrangement = Arrangement.spacedBy(3.dp),
                modifier = Modifier.weight(1f),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = title,
                        color = colors.foreground,
                        fontSize = 17.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (agentId == "intelligence-hub" || coordinatorEnabled) {
                        Text(
                            text = "主控",
                            color = colors.brandBright,
                            fontSize = 10.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.brand.copy(alpha = 0.14f))
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                    }
                }
                Text(
                    text = roleLine.ifBlank { statusText },
                    color = colors.mutedForeground,
                    fontSize = 13.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Text(
                text = if (copiedId) "已复制 ID" else "@$agentId",
                color = if (copiedId) colors.brandBright else colors.mutedForeground,
                fontFamily = FontFamily.Monospace,
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .clip(RoundedCornerShape(7.dp))
                    .background(colors.muted)
                    .bouncyClickable(pressedScale = 0.94f, onClick = onCopyId)
                    .padding(horizontal = 8.dp, vertical = 4.dp),
            )
        }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier
                    .clip(RoundedCornerShape(999.dp))
                    .background(statusColor.copy(alpha = 0.13f))
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(6.dp)
                        .clip(CircleShape)
                        .background(statusColor),
                )
                Text(
                    text = statusText,
                    color = statusColor,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
            if (model.isNotBlank()) {
                Text(
                    text = model.substringAfterLast('/'),
                    color = colors.foreground,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted)
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                )
            }
            val effortText = profileEffortLabel(effort)
            if (effortText.isNotBlank()) {
                Text(
                    text = "思考 $effortText",
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted)
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                )
            }
            if (windowCount > 0) {
                Text(
                    text = "$windowCount 个会话",
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted)
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                )
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AgentEmpowerEditorCard(
    agentId: String,
    profile: AgentProfileData,
    availablePlugins: List<InstalledPluginItem>,
    onSaved: () -> Unit,
    onRetired: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var nickname by remember(agentId, profile.nickname) { mutableStateOf(profile.nickname) }
    var description by remember(agentId, profile.description) { mutableStateOf(profile.description) }
    var persona by remember(agentId, profile.persona) { mutableStateOf(profile.persona) }
    var workflow by remember(agentId, profile.workflow) { mutableStateOf(profile.workflow) }
    var trigger by remember(agentId, profile.trigger) { mutableStateOf(profile.trigger.ifBlank { "event_only" }) }
    var ownedProjectsText by remember(agentId, profile.ownedProjects) {
        mutableStateOf(profile.ownedProjects.joinToString(", "))
    }
    var selectedPlugins by remember(agentId, profile.plugins) {
        mutableStateOf(profile.plugins.toSet())
    }
    var saving by remember { mutableStateOf(false) }
    var feedback by remember { mutableStateOf("") }
    var confirmRetire by remember { mutableStateOf(false) }
    var retiring by remember { mutableStateOf(false) }

    CardShell {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.padding(14.dp),
        ) {
            Text("4 轴赋能配置", color = colors.foreground, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
            ContactFieldBox(
                label = "昵称（全局显示名，留空恢复原名）",
                value = nickname,
                onValueChange = { nickname = it },
                placeholder = profile.name.ifBlank { agentId },
            )
            ContactFieldBox("职责说明", description, { description = it }, placeholder = "描述该智能体的职责范围")
            ContactFieldBox("人格 (persona)", persona, { persona = it }, placeholder = "如 architect / developer / analyst")
            ContactFieldBox("工作流 (workflow)", workflow, { workflow = it }, placeholder = "如 plan_execute / iterative_dev")
            ContactFieldBox("负责项目（逗号分隔）", ownedProjectsText, { ownedProjectsText = it }, placeholder = "如 projects/astmora")

            Text("触发模式", color = colors.mutedForeground, fontSize = 11.5.sp)
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.horizontalScroll(rememberScrollState()),
            ) {
                listOf(
                    "event_only" to "事件触发",
                    "proactive_pulse" to "主动脉冲",
                    "condition_probe" to "条件探针",
                ).forEach { (id, label) ->
                    AnimatedFilterChip(label = label, selected = trigger == id) { trigger = id }
                }
            }

            if (availablePlugins.isNotEmpty()) {
                Text("挂载插件 (${selectedPlugins.size})", color = colors.mutedForeground, fontSize = 11.5.sp)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    availablePlugins.forEach { plugin ->
                        val active = selectedPlugins.contains(plugin.id)
                        AnimatedFilterChip(label = plugin.name, selected = active) {
                            selectedPlugins = if (active) {
                                selectedPlugins - plugin.id
                            } else {
                                selectedPlugins + plugin.id
                            }
                        }
                    }
                }
            }

            if (feedback.isNotBlank()) {
                Text(
                    text = feedback,
                    color = if (feedback.contains("失败")) colors.destructive else colors.statusOnline,
                    fontSize = 12.sp,
                )
            }

            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                SmallButton(if (saving) "保存中…" else "保存赋能配置", enabled = !saving) {
                    haptics.tick()
                    saving = true
                    feedback = ""
                    val projs = ownedProjectsText.split(',', '，').map { it.trim() }.filter { it.isNotEmpty() }
                    scope.launch {
                        WorkbenchApi.saveAgentEmpowerment(
                            agentId = agentId,
                            nickname = nickname,
                            persona = persona,
                            workflow = workflow,
                            plugins = selectedPlugins.toList(),
                            trigger = trigger,
                            description = description,
                            ownedProjects = projs,
                        ).fold(
                            onSuccess = {
                                feedback = "赋能配置已保存"
                                onSaved()
                            },
                            onFailure = { err ->
                                feedback = err.message ?: "保存失败"
                            },
                        )
                        saving = false
                    }
                }
            }
        }
    }

    if (agentId != "intelligence-hub") {
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.padding(14.dp),
            ) {
                Text("生命周期管理", color = colors.mutedForeground, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                if (!confirmRetire) {
                    Text(
                        text = "移除此智能体（归档并停用）",
                        color = colors.destructive,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.destructive.copy(alpha = 0.10f))
                            .clickable { confirmRetire = true }
                            .padding(horizontal = 10.dp, vertical = 7.dp),
                    )
                } else {
                    Text(
                        text = "确认移除 @$agentId？其历史档案会保留，但不再出现在活跃通讯录。",
                        color = colors.destructive,
                        fontSize = 12.sp,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        TextButton("取消", enabled = !retiring) { confirmRetire = false }
                        Text(
                            text = if (retiring) "移除中…" else "确认移除",
                            color = colors.onBrand,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(7.dp))
                                .background(colors.destructive)
                                .clickable(enabled = !retiring) {
                                    retiring = true
                                    scope.launch {
                                        WorkbenchApi.retireAgent(agentId).fold(
                                            onSuccess = { onRetired() },
                                            onFailure = { err ->
                                                feedback = err.message ?: "移除失败"
                                                retiring = false
                                                confirmRetire = false
                                            },
                                        )
                                    }
                                }
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                        )
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CreateAgentDialog(
    onDismiss: () -> Unit,
    onCreated: (AgentSummary) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var id by remember { mutableStateOf("") }
    var name by remember { mutableStateOf("") }
    var description by remember { mutableStateOf("") }
    var persona by remember { mutableStateOf("") }
    var workflow by remember { mutableStateOf("") }
    var trigger by remember { mutableStateOf("event_only") }
    var plugins by remember { mutableStateOf<List<InstalledPluginItem>>(emptyList()) }
    var selectedPlugins by remember { mutableStateOf<Set<String>>(emptySet()) }
    var workClients by remember { mutableStateOf<List<WorkClient>>(emptyList()) }
    var localAcpAgents by remember { mutableStateOf<List<AcpAgentOption>>(emptyList()) }
    var selectedDeviceId by remember { mutableStateOf("") }
    var engineMode by remember { mutableStateOf("api") }
    var selectedAcpDevice by remember { mutableStateOf("") }
    var selectedAcpProvider by remember { mutableStateOf("") }
    var creating by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }

    LaunchedEffect(Unit) {
        WorkbenchApi.listPlugins().onSuccess { catalog ->
            plugins = catalog.plugins.filter { it.enabled }
        }
        WorkbenchApi.clients().onSuccess { workClients = it }
        WorkbenchApi.modelCatalog().onSuccess { localAcpAgents = it.acpAgents }
    }

    val selectableHandsClients = remember(workClients, selectedDeviceId) {
        dedupePeerWorkClients(
            workClients.filter { isSelectableWorkClient(it) && it.online },
            pinnedIds = setOfNotNull(selectedDeviceId.takeIf { it.isNotBlank() }),
        )
    }
    val creatorContext = androidx.compose.ui.platform.LocalContext.current
    val discoveredHosts by HostDiscoveryCache.hosts.collectAsState()
    LaunchedEffect(Unit) { HostDiscoveryCache.refreshIfStale(creatorContext) }
    val peerHostMatches = remember(workClients, discoveredHosts) {
        workClients.associate { it.id to matchDiscoveredHost(it, discoveredHosts) }
    }
    val remoteAcpPeers = remember(workClients, peerHostMatches, selectedAcpDevice, selectedDeviceId) {
        dedupePeerWorkClients(
            workClients.filter { isRemoteAcpPeer(it) },
            pinnedIds = setOfNotNull(
                selectedAcpDevice.takeIf { isRemoteAcpDeviceId(it) },
                selectedDeviceId.takeIf { it.isNotBlank() },
            ),
        ).sortedBy { discoveredRouteRank(peerHostMatches[it.id]) }
    }
    val effectiveComputeDevice = resolveEffectiveAcpDevice(selectedAcpDevice, selectedDeviceId)
    val computeAcpOptions = remember(effectiveComputeDevice, localAcpAgents, workClients) {
        val raw = if (isRemoteAcpDeviceId(effectiveComputeDevice)) {
            workClients.firstOrNull { it.id == effectiveComputeDevice }?.acpAgents.orEmpty()
        } else {
            localAcpAgents
        }
        raw.filter { it.available }
    }
    LaunchedEffect(engineMode, computeAcpOptions) {
        if (engineMode != "acp") return@LaunchedEffect
        if (computeAcpOptions.none { it.id == selectedAcpProvider }) {
            selectedAcpProvider = computeAcpOptions.firstOrNull()?.id.orEmpty()
        }
    }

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
            Text("新建专业智能体", color = colors.foreground, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
            ContactFieldBox("智能体 ID（英文小写与短横线）", id, { id = it }, placeholder = "如 frontend-lead")
            ContactFieldBox("显示名称", name, { name = it }, placeholder = "如 前端负责人")
            ContactFieldBox("职责说明", description, { description = it }, placeholder = "负责什么项目或专业领域")
            ContactFieldBox("人格（可选）", persona, { persona = it }, placeholder = "如 developer")
            ContactFieldBox("工作流（可选）", workflow, { workflow = it }, placeholder = "如 plan_execute")
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.horizontalScroll(rememberScrollState()),
            ) {
                listOf("event_only" to "事件触发", "proactive_pulse" to "主动脉冲").forEach { (tid, label) ->
                    AnimatedFilterChip(label = label, selected = trigger == tid) { trigger = tid }
                }
            }
            if (plugins.isNotEmpty()) {
                Text("挂载插件", color = colors.mutedForeground, fontSize = 11.5.sp)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    plugins.forEach { plugin ->
                        val active = selectedPlugins.contains(plugin.id)
                        AnimatedFilterChip(label = plugin.name, selected = active) {
                            selectedPlugins = if (active) selectedPlugins - plugin.id else selectedPlugins + plugin.id
                        }
                    }
                }
            }
            Text("执行设备（手）", color = colors.mutedForeground, fontSize = 11.5.sp)
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                AnimatedFilterChip(label = "本机", selected = selectedDeviceId.isEmpty()) {
                    selectedDeviceId = ""
                    if (selectedAcpDevice == "local") selectedAcpDevice = ""
                }
                selectableHandsClients.forEach { peer ->
                    AnimatedFilterChip(
                        label = peer.name.ifBlank { peer.id },
                        selected = selectedDeviceId == peer.id,
                    ) {
                        selectedDeviceId = peer.id
                    }
                }
            }
            Text("执行引擎", color = colors.mutedForeground, fontSize = 11.5.sp)
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                AnimatedFilterChip(label = "API", selected = engineMode == "api") { engineMode = "api" }
                AnimatedFilterChip(label = "ACP", selected = engineMode == "acp") { engineMode = "acp" }
            }
            if (engineMode == "acp") {
                Text("ACP 算力节点（脑）", color = colors.mutedForeground, fontSize = 11.5.sp)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    AnimatedFilterChip(label = "跟随执行设备（同机）", selected = selectedAcpDevice.isEmpty()) {
                        selectedAcpDevice = ""
                    }
                    if (selectedDeviceId.isNotEmpty()) {
                        AnimatedFilterChip(label = "本机（中心主机）", selected = selectedAcpDevice == "local") {
                            selectedAcpDevice = "local"
                        }
                    }
                    remoteAcpPeers.forEach { peer ->
                        val route = peerHostMatches[peer.id]
                        AnimatedFilterChip(
                            label = peer.name.ifBlank { peer.id } +
                                (route?.let { " · " + discoveredRouteLabel(it) } ?: ""),
                            selected = selectedAcpDevice == peer.id,
                        ) {
                            selectedAcpDevice = peer.id
                        }
                    }
                }
                if (isBrainHandsSplit(effectiveComputeDevice, selectedDeviceId)) {
                    Text(
                        text = "跨机脑手分离：${workDeviceLabel(resolveEffectiveBrainHost(effectiveComputeDevice), workClients)} 推理 → ${workDeviceLabel(selectedDeviceId, workClients)} 执行",
                        color = colors.brandBright,
                        fontSize = 11.5.sp,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.brand.copy(alpha = 0.12f))
                            .border(1.dp, colors.brand.copy(alpha = 0.30f), RoundedCornerShape(8.dp))
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    )
                }
                Text("ACP 提供商", color = colors.mutedForeground, fontSize = 11.5.sp)
                if (computeAcpOptions.isEmpty()) {
                    Text("该算力节点暂无可用 ACP CLI", color = colors.mutedForeground, fontSize = 11.5.sp)
                } else {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        computeAcpOptions.forEach { opt ->
                            AnimatedFilterChip(
                                label = opt.name.ifBlank { opt.id },
                                selected = selectedAcpProvider == opt.id,
                            ) {
                                selectedAcpProvider = opt.id
                            }
                        }
                    }
                }
            }
            if (error.isNotBlank()) {
                Text(error, color = colors.destructive, fontSize = 12.sp)
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton("取消", enabled = !creating, onClick = onDismiss)
                SmallButton(if (creating) "创建中…" else "创建", enabled = !creating && id.trim().isNotBlank()) {
                    haptics.tick()
                    creating = true
                    error = ""
                    scope.launch {
                        WorkbenchApi.createEmpoweredAgent(
                            id = id.trim(),
                            name = name.trim().ifBlank { id.trim() },
                            description = description.trim(),
                            persona = persona.trim(),
                            workflow = workflow.trim(),
                            plugins = selectedPlugins.toList(),
                            trigger = trigger,
                            deviceId = selectedDeviceId,
                            acpDevice = if (engineMode == "acp") selectedAcpDevice else "",
                            engine = if (engineMode == "acp" && selectedAcpProvider.isNotBlank()) "acp:$selectedAcpProvider" else "",
                        ).fold(
                            onSuccess = { created ->
                                creating = false
                                onCreated(created)
                            },
                            onFailure = { err ->
                                creating = false
                                error = err.message ?: "创建失败"
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ContactFieldBox(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
) {
    val colors = LocalWorkbenchColors.current
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, color = colors.mutedForeground, fontSize = 11.5.sp)
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = true,
            textStyle = TextStyle(color = colors.foreground, fontSize = 13.5.sp),
            cursorBrush = SolidColor(colors.brandBright),
            modifier = Modifier
                .fillMaxWidth()
                .height(38.dp)
                .clip(RoundedCornerShape(8.dp))
                .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                .padding(horizontal = 10.dp, vertical = 9.dp),
            decorationBox = { inner ->
                Box {
                    if (value.isBlank()) Text(placeholder, color = colors.mutedForeground, fontSize = 12.5.sp)
                    inner()
                }
            },
        )
    }
}

private fun JsonObject.pStr(key: String): String =
    (this[key] as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim().orEmpty()

private fun JsonElement?.pStringList(): List<String> = (this as? JsonArray)
    ?.mapNotNull { el ->
        (el as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim()?.ifBlank { null }
    }
    .orEmpty()

private fun profilePlaceLabel(place: String): String = when (place) {
    "main" -> "主会话"
    "coordinator" -> "主控"
    "collab" -> "协作"
    "temporary" -> "临时"
    else -> place
}

private fun profileStatusLabel(status: String): String = when (status) {
    "running" -> "正在忙"
    "failed" -> "出错了"
    "stopped" -> "已停下"
    "created" -> "待命"
    else -> status
}

private fun profileEffortLabel(effort: String): String = when (effort) {
    "high" -> "高"
    "max" -> "最深"
    "low" -> "低"
    else -> effort
}

private fun formatProfileTime(iso: String): String {
    if (iso.isBlank()) return ""
    return try {
        val parser = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss", Locale.US)
        parser.timeZone = TimeZone.getTimeZone("UTC")
        val parsed = parser.parse(iso.substringBefore('.').trimEnd('Z')) ?: return iso
        SimpleDateFormat("M/d HH:mm", Locale.getDefault()).format(parsed)
    } catch (_: Exception) {
        iso
    }
}
