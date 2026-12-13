package ai.astmora.workbench

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Handles one-tap Answer / Decline buttons on the incoming voice call notification.
 */
class IncomingCallActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        when (action) {
            IncomingCallController.ACTION_ANSWER_CALL -> {
                val call = IncomingCallController.parseCallFromIntent(intent)
                    ?: IncomingCallController.activeCall.value
                    ?: return
                IncomingCallController.answerCall(context.applicationContext, call)
            }
            IncomingCallController.ACTION_DECLINE_CALL -> {
                val callId = intent.getStringExtra(IncomingCallController.EXTRA_CALL_ID)
                    ?.trim()
                    .orEmpty()
                    .ifEmpty { IncomingCallController.activeCall.value?.callId.orEmpty() }
                IncomingCallController.declineCall(context.applicationContext, callId)
            }
        }
    }
}
