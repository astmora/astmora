package ai.astmora.workbench

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.lifecycle.ViewModel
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
    val serverConfigRevision: Int = 0,
    val previews: Map<String, RosterPreview> = emptyMap(),
)

internal class WorkbenchViewModel : ViewModel() {
    private val _uiState = MutableStateFlow(initialUiState())
    val uiState: StateFlow<WorkbenchUiState> = _uiState.asStateFlow()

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
            state.copy(
                selectedAgentId = id,
                selectedSessionId = session,
                chatOpen = id.isNotBlank(),
                section = WorkbenchSection.Messages,
            )
        }
    }

    fun closeChat() {
        _uiState.update { it.copy(chatOpen = false) }
    }

    fun selectSection(next: WorkbenchSection) {
        _uiState.update { state ->
            state.copy(
                section = next,
                chatOpen = if (next == WorkbenchSection.Messages) false else state.chatOpen,
            )
        }
    }

    fun updateAgent(next: AgentSummary) {
        _uiState.update { state ->
            state.copy(agents = state.agents.map { if (it.id == next.id) next else it })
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
