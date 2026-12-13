package ai.astmora.workbench

import android.app.KeyguardManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/**
 * Full-screen lock-screen-capable incoming call activity when Astmora Intelligence Hub proactively calls the user.
 */
class IncomingCallActivity : ComponentActivity() {
    private var initialCall: IncomingVoiceCall? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableLockScreenWake()
        initialCall = IncomingCallController.parseCallFromIntent(intent)
            ?: IncomingCallController.activeCall.value

        if (initialCall == null) {
            finish()
            return
        }

        setContent {
            val liveCall by IncomingCallController.activeCall.collectAsState()
            val call = liveCall ?: initialCall

            LaunchedEffect(liveCall) {
                if (liveCall == null) {
                    finish()
                }
            }

            if (call != null) {
                IncomingCallScreen(
                    call = call,
                    onAnswer = { handleAnswer(call) },
                    onDecline = { handleDecline(call) },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        IncomingCallController.parseCallFromIntent(intent)?.let {
            initialCall = it
        }
    }

    private fun enableLockScreenWake() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true)
            setTurnScreenOn(true)
        } else {
            @Suppress("DEPRECATION")
            window.addFlags(
                WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED or
                    WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON,
            )
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }

    private fun handleAnswer(call: IncomingVoiceCall) {
        val km = getSystemService(KeyguardManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && km != null && km.isKeyguardLocked) {
            km.requestDismissKeyguard(
                this,
                object : KeyguardManager.KeyguardDismissCallback() {
                    override fun onDismissSucceeded() {
                        IncomingCallController.answerCall(this@IncomingCallActivity, call)
                        finish()
                    }

                    override fun onDismissCancelled() {
                        IncomingCallController.answerCall(this@IncomingCallActivity, call)
                        finish()
                    }

                    override fun onDismissError() {
                        IncomingCallController.answerCall(this@IncomingCallActivity, call)
                        finish()
                    }
                },
            )
        } else {
            IncomingCallController.answerCall(this, call)
            finish()
        }
    }

    private fun handleDecline(call: IncomingVoiceCall) {
        IncomingCallController.declineCall(this, call.callId)
        finish()
    }
}

@Composable
private fun IncomingCallScreen(
    call: IncomingVoiceCall,
    onAnswer: () -> Unit,
    onDecline: () -> Unit,
) {
    val pulseTransition = rememberInfiniteTransition(label = "incoming-call-pulse")
    val outerScale by pulseTransition.animateFloat(
        initialValue = 1.0f,
        targetValue = 1.38f,
        animationSpec = infiniteRepeatable(
            animation = tween(1500, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "outer-scale",
    )
    val outerAlpha by pulseTransition.animateFloat(
        initialValue = 0.45f,
        targetValue = 0.0f,
        animationSpec = infiniteRepeatable(
            animation = tween(1500, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "outer-alpha",
    )
    val answerPulse by pulseTransition.animateFloat(
        initialValue = 1.0f,
        targetValue = 1.07f,
        animationSpec = infiniteRepeatable(
            animation = tween(800, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "answer-pulse",
    )

    val accent = if (call.isUrgent) Color(0xFFF97316) else Color(0xFF10B981)
    val bgBrush = Brush.verticalGradient(
        colors = listOf(
            Color(0xFF071311),
            Color(0xFF0A1B18),
            Color(0xFF050A0A),
        ),
    )

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = Modifier
            .fillMaxSize()
            .background(bgBrush)
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 28.dp, vertical = 32.dp),
    ) {
        // Urgency pill
        Text(
            text = when {
                call.isGroupCall && call.participantCount > 0 ->
                    "P2P 群语音来电 · ${call.participantCount} 人在线"
                call.isGroupCall -> "P2P 群语音来电"
                call.isUrgent -> "紧急语音来电"
                else -> "Astmora 实时语音来电"
            },
            color = accent,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier
                .clip(RoundedCornerShape(999.dp))
                .background(accent.copy(alpha = 0.16f))
                .border(1.dp, accent.copy(alpha = 0.35f), RoundedCornerShape(999.dp))
                .padding(horizontal = 14.dp, vertical = 6.dp),
        )

        Spacer(modifier = Modifier.height(48.dp))

        // Pulsing caller orb
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.size(164.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(124.dp)
                    .scale(outerScale)
                    .clip(CircleShape)
                    .background(accent.copy(alpha = outerAlpha)),
            )
            Box(
                modifier = Modifier
                    .size(116.dp)
                    .clip(CircleShape)
                    .background(accent.copy(alpha = 0.18f))
                    .border(1.5.dp, accent.copy(alpha = 0.45f), CircleShape),
            )
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(88.dp)
                    .clip(CircleShape)
                    .background(
                        Brush.linearGradient(
                            colors = listOf(accent, Color(0xFF0F766E)),
                        ),
                    ),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_audio_lines),
                    contentDescription = null,
                    tint = Color.White,
                    modifier = Modifier.size(38.dp),
                )
            }
        }

        Spacer(modifier = Modifier.height(24.dp))

        Text(
            text = call.agentName,
            color = Color.White,
            fontSize = 28.sp,
            fontWeight = FontWeight.Bold,
            textAlign = TextAlign.Center,
        )

        Spacer(modifier = Modifier.height(10.dp))

        Text(
            text = call.reason,
            color = Color(0xFFD1FAE5),
            fontSize = 16.sp,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
        )

        if (call.openingLine.isNotBlank() && call.openingLine != call.reason) {
            Spacer(modifier = Modifier.height(18.dp))
            Text(
                text = "“${call.openingLine}”",
                color = Color(0xFF94A3B8),
                fontSize = 13.sp,
                lineHeight = 20.sp,
                textAlign = TextAlign.Center,
                maxLines = 4,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color.White.copy(alpha = 0.06f))
                    .border(1.dp, Color.White.copy(alpha = 0.10f), RoundedCornerShape(16.dp))
                    .padding(horizontal = 16.dp, vertical = 12.dp),
            )
        }

        Spacer(modifier = Modifier.weight(1f))

        Text(
            text = "接听后将自动开启免提实时语音通话",
            color = Color(0xFF64748B),
            fontSize = 12.sp,
        )

        Spacer(modifier = Modifier.height(28.dp))

        // Decline / Answer call buttons
        Row(
            horizontalArrangement = Arrangement.SpaceEvenly,
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(72.dp)
                        .clip(CircleShape)
                        .background(Color(0xFFEF4444))
                        .clickable(onClick = onDecline),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_phone_off),
                        contentDescription = "挂断",
                        tint = Color.White,
                        modifier = Modifier.size(30.dp),
                    )
                }
                Spacer(modifier = Modifier.height(10.dp))
                Text(
                    text = "挂断",
                    color = Color(0xFFE2E8F0),
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                )
            }

            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(72.dp)
                        .scale(answerPulse)
                        .clip(CircleShape)
                        .background(Color(0xFF10B981))
                        .clickable(onClick = onAnswer),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_phone),
                        contentDescription = "接听",
                        tint = Color.White,
                        modifier = Modifier.size(30.dp),
                    )
                }
                Spacer(modifier = Modifier.height(10.dp))
                Text(
                    text = "接听",
                    color = Color(0xFFE2E8F0),
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }

        Spacer(modifier = Modifier.height(24.dp))
    }
}
