package ai.astmora.workbench

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.lifecycle.ViewModel
import android.os.SystemClock
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

@Immutable
internal data class RosterPreview(val text: String, val at: String)

@Immutable
internal data class WorkbenchUiState(
    val section: WorkbenchSection = WorkbenchSection.Messages,
    val agents: List<AgentSummary> = emptyList(),
    val agentsLoading: Boolean = true,
    val agentsError: String = "",
    val selectedAgentId: String = "",
    val selectedSessionId: String = "",
    val chatOpen: Boolean = false,
    val returnSection: WorkbenchSection? = null,
    val serverConfigRevision: Int = 0,
    val previews: Map<String, RosterPreview> = emptyMap(),
)

/** 命令面板浮层（服务通知/全局看板）请求：待 [WorkbenchRoot] 消费，Back 回 [from] 核心页。 */
@Immutable
internal data class WorkbenchOverlayRequest(
    val kind: OverlayKind,
    val from: WorkbenchSection,
) {
    enum class OverlayKind { Notices, GlobalBoard }
}

internal class WorkbenchViewModel : ViewModel() {
    private val _uiState = MutableStateFlow(initialUiState())
    val uiState: StateFlow<WorkbenchUiState> = _uiState.asStateFlow()

    /** 页签点击去抖（工单 #28）：距上次已生效点击不足 150ms 的新点击直接忽略。 */
    private var lastTabClickAt: Long = 0L

    private fun WorkbenchUiState.toNav() = WorkbenchNavState(section, chatOpen, returnSection)

    private fun WorkbenchUiState.withNav(nav: WorkbenchNavState) = copy(
        section = nav.section,
        chatOpen = nav.chatOpen,
        returnSection = nav.returnSection,
    )

    /** 挂起的浮层打开请求（服务通知/全局看板，带来源核心页）。 */
    private val _overlayRequest = MutableStateFlow<WorkbenchOverlayRequest?>(null)
    val overlayRequest: StateFlow<WorkbenchOverlayRequest?> = _overlayRequest.asStateFlow()

    private fun initialUiState(): WorkbenchUiState {
        val cachedAgents = WorkbenchCacheDb.readAgents()
        val cachedPreviews = WorkbenchCacheDb.readPreviews()
        return WorkbenchUiState(
            agents = cachedAgents,
            agentsLoading = cachedAgents.isEmpty(),
            previews = cachedPreviews,
        )
    }

    suspend fun reloadAgents() {
        if (_uiState.value.agents.isEmpty()) {
            _uiState.update { it.copy(agentsLoading = true) }
        }
        WorkbenchApi.agents().fold(
            onSuccess = { rows ->
                WorkbenchCacheDb.writeAgentsAsync(rows)
                _uiState.update { state ->
                    val keepSelected = rows.any { it.id == state.selectedAgentId }
                    state.copy(
                        agents = rows,
                        agentsLoading = false,
                        agentsError = "",
                        selectedAgentId = if (keepSelected) state.selectedAgentId else "",
                        chatOpen = keepSelected && state.chatOpen,
                    )
                }
            },
            onFailure = { err ->
                _uiState.update { state ->
                    state.copy(
                        agentsLoading = false,
                        agentsError = err.message ?: "名单没有读到",
                    )
                }
            },
        )
    }

    fun openAgent(id: String, session: String = "") {
        _uiState.update { state ->
            state.withNav(reduceNav(state.toNav(), WorkbenchNavAction.OpenAgent(id))).let {
                it.copy(selectedAgentId = id, selectedSessionId = session)
            }
        }
    }

    fun closeChat() {
        _uiState.update { state ->
            state.withNav(reduceNav(state.toNav(), WorkbenchNavAction.CloseChat))
        }
    }

    /** 页签切换：确定性落点 + 去抖（150ms 窗口内只生效第一次）。 */
    fun selectSection(next: WorkbenchSection) {
        if (!shouldAcceptTabClick(SystemClock.elapsedRealtime() - lastTabClickAt)) return
        lastTabClickAt = SystemClock.elapsedRealtime()
        _uiState.update { state ->
            state.withNav(reduceNav(state.toNav(), WorkbenchNavAction.SelectSection(next)))
        }
    }

    /** 命令面板打开浮层：强制回消息宿主页并记录来源，供 Back 分层回退。 */
    fun openOverlay(kind: WorkbenchOverlayRequest.OverlayKind) {
        if (!shouldAcceptTabClick(SystemClock.elapsedRealtime() - lastTabClickAt)) return
        lastTabClickAt = SystemClock.elapsedRealtime()
        val source = _uiState.value.section
        _uiState.update { state ->
            state.withNav(reduceNav(state.toNav(), WorkbenchNavAction.OpenOverlayFrom(source)))
        }
        _overlayRequest.value = WorkbenchOverlayRequest(kind, source)
    }

    fun consumeOverlayRequest() {
        _overlayRequest.value = null
    }

    /** 浮层 Back：回到来源核心页（无来源则留在消息根）。 */
    fun returnToOverlaySource() {
        _uiState.update { state ->
            state.withNav(reduceNav(state.toNav(), WorkbenchNavAction.ReturnToSource))
        }
    }

    fun updateAgent(next: AgentSummary) {
        var updatedAgents: List<AgentSummary> = emptyList()
        _uiState.update { state ->
            val updated = state.agents.map { if (it.id == next.id) next else it }
            updatedAgents = updated
            state.copy(agents = updated)
        }
        if (updatedAgents.isNotEmpty()) {
            WorkbenchCacheDb.writeAgentsAsync(updatedAgents)
        }
    }

    fun mergePreviews(next: Map<String, RosterPreview>) {
        if (next.isEmpty()) return
        val merged = _uiState.value.previews + next
        WorkbenchCacheDb.writePreviewsAsync(merged)
        _uiState.update { state ->
            state.copy(previews = state.previews + next)
        }
    }

    fun notifyServerConfigChanged(context: Context) {
        ChatTranscriptCache.clear()
        WorkbenchCacheDb.clearAllAsync()
        WorkbenchApi.startBridge(context)
        _uiState.update { state ->
            state.copy(
                agentsLoading = true,
                previews = emptyMap(),
                serverConfigRevision = state.serverConfigRevision + 1,
            )
        }
    }
}
