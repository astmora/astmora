package ai.astmora.workbench

import android.content.Intent
import android.net.Uri
import androidx.core.content.IntentCompat

data class WorkbenchNotificationRoute(
    val agentId: String,
    val sessionId: String,
    val stamp: Long,
    val decisionKind: String = "",
    val decisionId: String = "",
    val groupId: String = "",
    val openVoiceCall: Boolean = false,
)

data class WorkbenchIncomingShare(
    val text: String,
    val uris: List<Uri>,
    val stamp: Long,
)

fun Intent.workbenchNotificationRoute(): WorkbenchNotificationRoute? {
    val decisionKind = getStringExtra("decision_kind")?.trim().orEmpty()
    val decisionId = getStringExtra("decision_id")?.trim().orEmpty()
    val groupId = getStringExtra("group_id")?.trim().orEmpty()
    val openVoiceCall = getBooleanExtra("open_voice_call", false)
    val agent = getStringExtra("reply_agent")?.trim().orEmpty()
        .ifEmpty { if (openVoiceCall) INTELLIGENCE_HUB_AGENT_ID else "" }
    val rawSession = getStringExtra("reply_session")?.trim().orEmpty()
        .ifEmpty { if (openVoiceCall) "main" else "" }
    if (!openVoiceCall && groupId.isEmpty() && decisionId.isEmpty() && (agent.isEmpty() || rawSession.isEmpty())) return null
    val session = if (rawSession.isEmpty() || rawSession == "user:$agent") "main" else rawSession
    return WorkbenchNotificationRoute(
        agentId = agent,
        sessionId = session,
        stamp = System.currentTimeMillis(),
        decisionKind = decisionKind,
        decisionId = decisionId,
        groupId = groupId,
        openVoiceCall = openVoiceCall,
    )
}

fun Intent.workbenchIncomingShare(): WorkbenchIncomingShare? {
    val action = action ?: return null
    if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) return null
    val subject = getStringExtra(Intent.EXTRA_SUBJECT)?.trim().orEmpty()
    val body = getStringExtra(Intent.EXTRA_TEXT)?.trim().orEmpty()
    val combinedText = listOf(subject, body)
        .filter { it.isNotBlank() }
        .distinct()
        .joinToString("\n")
    val uris = buildList {
        if (action == Intent.ACTION_SEND) {
            IntentCompat.getParcelableExtra(this@workbenchIncomingShare, Intent.EXTRA_STREAM, Uri::class.java)
                ?.let { add(it) }
        } else {
            IntentCompat.getParcelableArrayListExtra(this@workbenchIncomingShare, Intent.EXTRA_STREAM, Uri::class.java)
                ?.forEach { add(it) }
        }
    }
    if (combinedText.isBlank() && uris.isEmpty()) return null
    return WorkbenchIncomingShare(
        text = combinedText,
        uris = uris,
        stamp = System.currentTimeMillis(),
    )
}
