package ai.astmora.workbench

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Shader
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas as ComposeCanvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import ai.astmora.workbench.launcher.PhoneAgentRunState
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

/**
 * Live intelligence state of the Astmora Core Robot Hub.
 * Drives both the miniature obsidian-visor avatar and the full Hub telemetry badge.
 */
internal enum class AstmoraCoreMood(
    val label: String,
    val visorCode: String,
    val accentArgb: Int,
    val glowArgb: Int,
) {
    Standby("中枢待命", "READY", 0xFF38BDF8.toInt(), 0x5538BDF8),
    Drive("主屏操控", "ACTIVE", 0xFF10B981.toInt(), 0x5510B981),
    Listening("聆听指令", "LISTEN", 0xFF60A5FA.toInt(), 0x6660A5FA),
    Thinking("智能执行", "EXEC", 0xFF818CF8.toInt(), 0x66818CF8),
    Speaking("语音播报", "VOICE", 0xFF2DD4BF.toInt(), 0x662DD4BF),
    Confirm("等待确认", "CHECK", 0xFFF59E0B.toInt(), 0x77F59E0B),
    Stopped("已接管暂停", "HOLD", 0xFFF43F5E.toInt(), 0x66F43F5E),
    ;

    /**
     * True only when the core is actively performing live work (listening, thinking, speaking,
     * waiting for confirmation, or paused under takeover). Both [Standby] and [Drive] are resting
     * control-mode postures and must not spin a continuous 60-120 FPS animation while idle.
     */
    val isActiveVisual: Boolean
        get() = this != Standby && this != Drive
}

internal fun resolveAstmoraCoreMood(
    ui: MeshLiveUiState,
    agentState: PhoneAgentRunState? = null,
): AstmoraCoreMood = when {
    agentState?.pendingConfirmSummary != null || ui.pendingConfirms.isNotEmpty() -> AstmoraCoreMood.Confirm
    ui.humanTakeover -> AstmoraCoreMood.Stopped
    ui.voicePhase == MeshVoiceListeningPhase.Listening ||
        ui.voicePhase == MeshVoiceListeningPhase.Finalizing -> AstmoraCoreMood.Listening
    ui.voicePhase == MeshVoiceListeningPhase.Speaking -> AstmoraCoreMood.Speaking
    agentState?.running == true || ui.busy || ui.voicePhase == MeshVoiceListeningPhase.Thinking -> AstmoraCoreMood.Thinking
    ui.mode == MeshLiveMode.Drive -> AstmoraCoreMood.Drive
    else -> AstmoraCoreMood.Standby
}

/**
 * Pure-vector industrial-design "Astmora Core" ceramic-white + obsidian-visor robot emblem renderer.
 * Shared across:
 * - Global floating edge Core orb (`FloatingOrbView` in `AstmoraOverlayService`)
 * - Home screen bottom Jewel Hub pill & Negative-One Intelligence Hub (`AstmoraHomeScreen`)
 * - Unified Intelligence Hub sheet header (`LauncherAiAssistantSheet` / `MeshLiveControlSheet`)
 * - Settings overview card (`WorkbenchSettings`)
 */
internal object AstmoraCoreCanvasDrawer {
    private class DrawScratch {
        val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
        val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeCap = Paint.Cap.ROUND
            strokeJoin = Paint.Join.ROUND
        }
        val glow = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
        val shellPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
        val visorPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
        val eyePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeCap = Paint.Cap.ROUND
            strokeJoin = Paint.Join.ROUND
        }
        val rect = RectF()
        val path = Path()
        var lastGlowR = -1f
        var lastGlowColor = 0
        var lastShellSize = -1f
    }

    private val scratchLocal = ThreadLocal.withInitial { DrawScratch() }
    private val bitmapPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    private val spriteLock = Any()
    @Volatile
    private var boyLivingBitmap: Bitmap? = null
    @Volatile
    private var girlLivingBitmap: Bitmap? = null

    private fun loadLivingSprite(context: Context, isGirl: Boolean): Bitmap? {
        val cached = if (isGirl) girlLivingBitmap else boyLivingBitmap
        if (cached != null && !cached.isRecycled) return cached
        synchronized(spriteLock) {
            val again = if (isGirl) girlLivingBitmap else boyLivingBitmap
            if (again != null && !again.isRecycled) return again
            val resId = if (isGirl) R.drawable.astmora_girl_living_robot else R.drawable.astmora_living_robot
            val opts = BitmapFactory.Options().apply {
                inPreferredConfig = Bitmap.Config.ARGB_8888
            }
            val decoded = runCatching {
                BitmapFactory.decodeResource(context.applicationContext.resources, resId, opts)
            }.getOrNull() ?: return null
            // Downscale to crisp 256px max height for ultra-fast 60fps Canvas drawing with tiny RAM footprint
            val maxH = 320
            val finalBmp = if (decoded.height > maxH) {
                val scale = maxH.toFloat() / decoded.height.toFloat()
                val tw = (decoded.width * scale).toInt().coerceAtLeast(1)
                val scaled = Bitmap.createScaledBitmap(decoded, tw, maxH, true)
                if (scaled !== decoded) decoded.recycle()
                scaled
            } else {
                decoded
            }
            if (isGirl) girlLivingBitmap = finalBmp else boyLivingBitmap = finalBmp
            return finalBmp
        }
    }

    /**
     * Renders the unified miniature 3D Living Hoodie Robot ("小墨" Boy / "小柠" Girl Cat-Ear)
     * with grounded sneaker contact shadow, active-only mood aura, and pixel-locked live OLED visor.
     * Used by the Android global floating overlay (`FloatingOrbView`), top badges, and compact hubs.
     */
    @JvmStatic
    fun drawMiniLivingRobot(
        context: Context?,
        canvas: Canvas,
        width: Float,
        height: Float,
        density: Float,
        mood: AstmoraCoreMood,
        phase: Float,
        blink: Boolean,
        rms: Float,
        pressed: Boolean,
        unread: Boolean,
    ) {
        if (width <= 2f || height <= 2f) return
        val appCtx = context?.applicationContext
        val isGirl = AstmoraRobotProfileStore.current.isGirl
        val bmp = if (appCtx != null) loadLivingSprite(appCtx, isGirl) else null
        if (bmp == null || bmp.isRecycled) {
            draw(canvas, width, height, density, mood, phase, blink, rms, pressed, unread)
            return
        }

        val s = scratchLocal.get() ?: return
        val clampedRms = rms.coerceIn(0f, 1f)
        val isVoiceActive = mood == AstmoraCoreMood.Listening || mood == AstmoraCoreMood.Speaking
        val isActive = isVoiceActive || mood == AstmoraCoreMood.Thinking || mood == AstmoraCoreMood.Confirm || mood == AstmoraCoreMood.Stopped
        val bob = sin(phase.toDouble()).toFloat()
        val scale = (if (pressed) 0.90f else 1f) * (1f + if (isVoiceActive) clampedRms * 0.035f else 0f)
        val accent = if (isGirl && (mood == AstmoraCoreMood.Standby || mood == AstmoraCoreMood.Drive || mood == AstmoraCoreMood.Listening)) {
            0xFFFB7185.toInt()
        } else {
            mood.accentArgb
        }

        // Preserve exact 4:5 sprite aspect ratio centered cleanly inside the view
        val aspect = bmp.width.toFloat() / bmp.height.toFloat().coerceAtLeast(1f)
        val availW = width * 0.94f
        val availH = height * 0.92f
        val drawH = min(availH, availW / aspect)
        val drawW = drawH * aspect
        val cx = width * 0.5f
        val cy = height * 0.49f

        canvas.save()
        canvas.translate(cx, cy + bob * 0.016f * drawH)
        canvas.scale(scale, scale)

        // 1. Subtle active-only mood ambient glow (zero clipped halo while idle!)
        if (isActive) {
            val auraR = (drawH * 0.48f + clampedRms * drawH * 0.07f).coerceAtLeast(1f)
            s.glow.shader = RadialGradient(
                0f,
                -drawH * 0.08f,
                auraR,
                intArrayOf(
                    Color.argb(if (isVoiceActive) 92 else 68, Color.red(accent), Color.green(accent), Color.blue(accent)),
                    Color.argb(24, Color.red(accent), Color.green(accent), Color.blue(accent)),
                    Color.TRANSPARENT,
                ),
                floatArrayOf(0.18f, 0.65f, 1f),
                Shader.TileMode.CLAMP,
            )
            canvas.drawCircle(0f, -drawH * 0.08f, auraR, s.glow)
        }

        // 2. Grounded sneaker contact shadow
        val shadowY = drawH * 0.475f
        val shadowRx = drawW * 0.34f
        val shadowRy = (drawH * 0.048f).coerceAtLeast(1.8f * density)
        s.fill.color = Color.argb(82, 2, 6, 18)
        s.rect.set(-shadowRx, shadowY - shadowRy, shadowRx, shadowY + shadowRy)
        canvas.drawOval(s.rect, s.fill)

        // 3. Crisp 3D Living Hoodie Robot sprite
        val left = -drawW * 0.5f
        val top = -drawH * 0.5f
        s.rect.set(left, top, left + drawW, top + drawH)
        val srcRect = Rect(0, 0, bmp.width, bmp.height)
        canvas.drawBitmap(bmp, srcRect, s.rect, bitmapPaint)

        // 4. Pixel-locked live OLED visor eyes / voice bars / scanner
        val vCxF = if (isGirl) 0.5078f else 0.5065f
        val vCyF = if (isGirl) 0.2700f else 0.2680f
        val vWF = if (isGirl) 0.3854f else 0.3776f
        val vHF = if (isGirl) 0.1875f else 0.1833f
        val visorCx = left + drawW * vCxF
        val visorCy = top + drawH * vCyF
        val visorRx = drawW * vWF * 0.5f
        val visorRy = drawH * vHF * 0.5f

        canvas.save()
        canvas.translate(visorCx, visorCy)
        drawVisorDisplay(
            canvas = canvas,
            s = s,
            size = drawW * 0.72f,
            density = density,
            visorRx = visorRx,
            visorRy = visorRy,
            visorCy = 0f,
            mood = mood,
            phase = phase,
            blink = blink,
            rms = clampedRms,
        )
        canvas.restore()

        // 5. Unread / notification badge dot cleanly anchored at top-right of hood
        if (unread) {
            val dotR = (drawW * 0.095f).coerceAtLeast(3.8f * density)
            val dx = drawW * 0.33f
            val dy = -drawH * 0.37f
            s.fill.color = if (isGirl) Color.rgb(251, 113, 133) else Color.rgb(56, 189, 248)
            canvas.drawCircle(dx, dy, dotR, s.fill)
            s.stroke.strokeWidth = (1.3f * density).coerceAtLeast(1f)
            s.stroke.color = Color.WHITE
            canvas.drawCircle(dx, dy, dotR, s.stroke)
        }

        canvas.restore()
    }

    @JvmStatic
    fun draw(
        canvas: Canvas,
        width: Float,
        height: Float,
        density: Float,
        mood: AstmoraCoreMood,
        phase: Float,
        blink: Boolean,
        rms: Float,
        pressed: Boolean,
        unread: Boolean,
    ) {
        if (width <= 2f || height <= 2f) return
        val s = scratchLocal.get() ?: return
        val size = min(width, height)
        val cx = width * 0.5f
        val cy = height * 0.5f
        val bob = sin(phase.toDouble()).toFloat()
        val clampedRms = rms.coerceIn(0f, 1f)
        val isVoiceActive = mood == AstmoraCoreMood.Listening || mood == AstmoraCoreMood.Speaking
        val pulseBoost = if (isVoiceActive) clampedRms * 0.08f * size else bob * 0.014f * size
        val scale = (if (pressed) 0.91f else 1f) * (1f + if (isVoiceActive) clampedRms * 0.03f else 0f)
        val isGirl = AstmoraRobotProfileStore.current.isGirl
        val accent = if (isGirl && (mood == AstmoraCoreMood.Standby || mood == AstmoraCoreMood.Drive || mood == AstmoraCoreMood.Listening)) {
            0xFFFB7185.toInt()
        } else {
            mood.accentArgb
        }

        canvas.save()
        canvas.translate(cx, cy + bob * 0.018f * size)
        canvas.scale(scale, scale)

        // 1. Subtle atmospheric radial halo
        val auraR = (0.48f * size + pulseBoost).coerceAtLeast(1f)
        if (abs(s.lastGlowR - auraR) > 1.5f || s.lastGlowColor != mood.glowArgb) {
            s.lastGlowR = auraR
            s.lastGlowColor = mood.glowArgb
            s.glow.shader = RadialGradient(
                0f,
                0f,
                auraR,
                intArrayOf(
                    mood.glowArgb,
                    Color.argb(38, Color.red(accent), Color.green(accent), Color.blue(accent)),
                    Color.TRANSPARENT,
                ),
                floatArrayOf(0.28f, 0.72f, 1f),
                Shader.TileMode.CLAMP,
            )
        }
        canvas.drawCircle(0f, 0f, auraR, s.glow)

        // 2. Thinking / Acting orbital precision ring
        if (mood == AstmoraCoreMood.Thinking || isVoiceActive) {
            val orbitR = size * 0.44f
            s.rect.set(-orbitR, -orbitR, orbitR, orbitR)
            s.stroke.strokeWidth = (size * 0.032f).coerceAtLeast(1.2f * density)
            s.stroke.color = Color.argb(if (isVoiceActive) 195 else 165, Color.red(accent), Color.green(accent), Color.blue(accent))
            val sweepStart = (phase * 180f / PI.toFloat()) % 360f
            val sweepSpan = if (isVoiceActive) 130f + clampedRms * 95f else 95f
            canvas.drawArc(s.rect, sweepStart, sweepSpan, false, s.stroke)
            s.stroke.color = Color.argb(90, 192, 132, 252)
            canvas.drawArc(s.rect, sweepStart + 180f, 52f, false, s.stroke)
        }

        // 3. Boy micro-antenna OR Girl cute sculpted cat ears + glowing side ear pods
        val headRx = size * 0.345f
        val headRy = size * 0.305f
        val earW = size * 0.072f
        val earH = size * 0.19f
        val earOffsetX = headRx + size * 0.012f

        if (isGirl) {
            // Girl persona signature: twin sculpted ceramic-white cat ears with soft sakura-pink inner recesses
            for (dir in intArrayOf(-1, 1)) {
                val baseInnerX = dir * headRx * 0.34f
                val baseOuterX = dir * headRx * 0.84f
                val tipX = dir * headRx * 0.72f
                val baseY = -headRy * 0.76f
                val tipY = -headRy * 1.24f

                s.path.reset()
                s.path.moveTo(baseInnerX, baseY)
                s.path.quadTo(tipX, tipY, baseOuterX, baseY + headRy * 0.18f)
                s.path.close()
                s.fill.color = Color.rgb(245, 246, 250)
                canvas.drawPath(s.path, s.fill)

                s.path.reset()
                s.path.moveTo(dir * headRx * 0.44f, baseY + headRy * 0.03f)
                s.path.quadTo(dir * headRx * 0.70f, tipY + headRy * 0.16f, dir * headRx * 0.74f, baseY + headRy * 0.14f)
                s.path.close()
                s.fill.color = Color.rgb(251, 182, 206)
                canvas.drawPath(s.path, s.fill)
            }
        } else {
            // Boy persona signature: sleek angled titanium micro-antenna on upper-right ear pod
            val antBaseX = earOffsetX - size * 0.015f
            val antBaseY = -earH * 0.42f
            val antTipX = earOffsetX + size * 0.042f
            val antTipY = -headRy - size * 0.115f
            s.stroke.strokeWidth = (size * 0.026f).coerceAtLeast(1.1f * density)
            s.stroke.color = Color.rgb(186, 198, 214)
            canvas.drawLine(antBaseX, antBaseY, antTipX, antTipY, s.stroke)
            s.fill.color = Color.rgb(226, 232, 240)
            canvas.drawCircle(antTipX, antTipY, (size * 0.032f).coerceAtLeast(1.5f * density), s.fill)
            s.fill.color = accent
            canvas.drawCircle(antTipX, antTipY, (size * 0.016f).coerceAtLeast(0.8f * density), s.fill)
        }

        for (dir in intArrayOf(-1, 1)) {
            val ex = dir * earOffsetX
            s.rect.set(ex - earW * 0.55f, -earH * 0.5f, ex + earW * 0.55f, earH * 0.5f)
            s.fill.color = Color.rgb(203, 213, 225)
            canvas.drawRoundRect(s.rect, earW * 0.5f, earW * 0.5f, s.fill)

            // Inner glowing aurora ear ring
            s.rect.set(ex - earW * 0.28f, -earH * 0.33f, ex + earW * 0.28f, earH * 0.33f)
            s.stroke.strokeWidth = (size * 0.022f).coerceAtLeast(1.0f * density)
            s.stroke.color = accent
            canvas.drawRoundRect(s.rect, earW * 0.3f, earW * 0.3f, s.stroke)
        }

        // 4. Matte ceramic-white sculpted robot head shell
        if (abs(s.lastShellSize - size) > 1.0f) {
            s.lastShellSize = size
            s.shellPaint.shader = LinearGradient(
                -headRx * 0.55f,
                -headRy,
                headRx * 0.65f,
                headRy,
                intArrayOf(
                    Color.rgb(248, 250, 252),
                    Color.rgb(226, 232, 240),
                    Color.rgb(186, 198, 214),
                ),
                floatArrayOf(0f, 0.58f, 1f),
                Shader.TileMode.CLAMP,
            )
            s.visorPaint.shader = LinearGradient(
                0f,
                -headRy * 0.68f,
                0f,
                headRy * 0.72f,
                intArrayOf(
                    Color.rgb(15, 23, 42),
                    Color.rgb(5, 8, 17),
                    Color.rgb(10, 15, 28),
                ),
                floatArrayOf(0f, 0.55f, 1f),
                Shader.TileMode.CLAMP,
            )
        }

        s.rect.set(-headRx, -headRy, headRx, headRy)
        val headCorner = size * 0.24f
        canvas.drawRoundRect(s.rect, headCorner, headCorner, s.shellPaint)

        // Subtle crisp ceramic rim hairline
        s.stroke.strokeWidth = (size * 0.022f).coerceAtLeast(0.8f * density)
        s.stroke.color = Color.argb(185, 255, 255, 255)
        canvas.drawRoundRect(s.rect, headCorner, headCorner, s.stroke)

        // 5. Recessed glossy jet-black obsidian curved visor
        val visorRx = headRx * 0.76f
        val visorRy = headRy * 0.68f
        val visorCy = size * 0.015f
        s.rect.set(-visorRx, visorCy - visorRy, visorRx, visorCy + visorRy)
        val visorCorner = size * 0.165f
        canvas.drawRoundRect(s.rect, visorCorner, visorCorner, s.visorPaint)

        // Visor subtle inner glass bezel
        s.stroke.strokeWidth = (size * 0.016f).coerceAtLeast(0.75f * density)
        s.stroke.color = Color.argb(90, Color.red(accent), Color.green(accent), Color.blue(accent))
        canvas.drawRoundRect(s.rect, visorCorner, visorCorner, s.stroke)

        // Top-left specular obsidian glass glint
        s.path.reset()
        s.path.moveTo(-visorRx * 0.65f, visorCy - visorRy * 0.62f)
        s.path.quadTo(
            -visorRx * 0.15f,
            visorCy - visorRy * 0.80f,
            visorRx * 0.35f,
            visorCy - visorRy * 0.66f,
        )
        s.stroke.strokeWidth = (size * 0.018f).coerceAtLeast(0.7f * density)
        s.stroke.color = Color.argb(58, 255, 255, 255)
        canvas.drawPath(s.path, s.stroke)

        // 6. Live expressive obsidian visor HUD (eyes / voice bars / scanner / confirm / hold)
        drawVisorDisplay(canvas, s, size, density, visorRx, visorRy, visorCy, mood, phase, blink, clampedRms)

        // 7. Subtle chin/collar micro-light strip (inspired by Image 3 collar glow)
        val collarW = headRx * 0.42f
        val collarY = headRy - size * 0.025f
        s.stroke.strokeWidth = (size * 0.022f).coerceAtLeast(1.0f * density)
        s.stroke.color = Color.argb(175, Color.red(accent), Color.green(accent), Color.blue(accent))
        canvas.drawLine(-collarW, collarY, collarW, collarY, s.stroke)

        // 8. Unread / alert indicator dot
        if (unread) {
            val dotR = size * 0.075f
            val dx = headRx * 0.85f
            val dy = -headRy * 0.85f
            s.fill.color = Color.rgb(56, 189, 248)
            canvas.drawCircle(dx, dy, dotR, s.fill)
            s.stroke.strokeWidth = (size * 0.02f).coerceAtLeast(0.8f * density)
            s.stroke.color = Color.WHITE
            canvas.drawCircle(dx, dy, dotR, s.stroke)
        }

        canvas.restore()
    }

    private fun drawVisorDisplay(
        canvas: Canvas,
        s: DrawScratch,
        size: Float,
        density: Float,
        visorRx: Float,
        visorRy: Float,
        visorCy: Float,
        mood: AstmoraCoreMood,
        phase: Float,
        blink: Boolean,
        rms: Float,
    ) {
        val isGirl = AstmoraRobotProfileStore.current.isGirl
        val accent = if (isGirl && (mood == AstmoraCoreMood.Standby || mood == AstmoraCoreMood.Drive || mood == AstmoraCoreMood.Listening)) {
            0xFFFB7185.toInt()
        } else {
            mood.accentArgb
        }
        val strokeW = (size * 0.044f).coerceAtLeast(1.5f * density)
        s.eyePaint.strokeWidth = strokeW

        when (mood) {
            AstmoraCoreMood.Listening, AstmoraCoreMood.Speaking -> {
                // Crisp 5-bar glowing voice equalizer inside obsidian visor
                val bars = 5
                val spanX = visorRx * 1.10f
                val stepX = spanX / (bars - 1)
                val startX = -spanX * 0.5f
                for (i in 0 until bars) {
                    val bx = startX + i * stepX
                    val centerWeight = 1f - abs(i - 2) * 0.25f
                    val wave = 0.5f + 0.5f * sin((phase * 2.4f + i * 1.15f).toDouble()).toFloat()
                    val amp = (0.24f + rms * 0.55f + wave * 0.28f) * centerWeight
                    val halfH = (visorRy * 0.54f * amp).coerceAtLeast(size * 0.026f)
                    s.eyePaint.color = if (i % 2 == 0) accent else Color.rgb(165, 180, 252)
                    s.eyePaint.strokeWidth = (size * 0.036f).coerceAtLeast(1.3f * density)
                    canvas.drawLine(bx, visorCy - halfH, bx, visorCy + halfH, s.eyePaint)
                }
            }

            AstmoraCoreMood.Thinking -> {
                // Atlas-style luminous horizontal scanning core pulse (inspired by Image 2)
                val scanX = cos((phase * 1.6f).toDouble()).toFloat() * visorRx * 0.42f
                val barHalfW = visorRx * 0.24f
                // Soft glow trace
                s.eyePaint.color = Color.argb(85, Color.red(accent), Color.green(accent), Color.blue(accent))
                s.eyePaint.strokeWidth = strokeW * 1.85f
                canvas.drawLine(scanX - barHalfW, visorCy, scanX + barHalfW, visorCy, s.eyePaint)
                // Crisp white-cyan core line
                s.eyePaint.color = Color.rgb(224, 242, 254)
                s.eyePaint.strokeWidth = strokeW * 0.9f
                canvas.drawLine(scanX - barHalfW * 0.78f, visorCy, scanX + barHalfW * 0.78f, visorCy, s.eyePaint)
            }

            AstmoraCoreMood.Confirm -> {
                // Amber high-contrast confirmation pulse
                val pulse = 0.85f + 0.15f * sin((phase * 2.2f).toDouble()).toFloat()
                s.eyePaint.color = Color.rgb(251, 191, 36)
                s.eyePaint.strokeWidth = strokeW * 1.1f
                canvas.drawLine(0f, visorCy - visorRy * 0.42f * pulse, 0f, visorCy + visorRy * 0.06f, s.eyePaint)
                s.fill.color = Color.rgb(254, 243, 199)
                canvas.drawCircle(0f, visorCy + visorRy * 0.34f, strokeW * 0.52f, s.fill)
            }

            AstmoraCoreMood.Stopped -> {
                // Crimson twin pause bars
                val barX = visorRx * 0.24f
                val halfH = visorRy * 0.34f
                s.eyePaint.color = Color.rgb(251, 113, 133)
                canvas.drawLine(-barX, visorCy - halfH, -barX, visorCy + halfH, s.eyePaint)
                canvas.drawLine(barX, visorCy - halfH, barX, visorCy + halfH, s.eyePaint)
            }

            AstmoraCoreMood.Standby, AstmoraCoreMood.Drive -> {
                val isGirl = AstmoraRobotProfileStore.current.isGirl
                val eyeOffsetX = visorRx * 0.38f
                val eyeW = visorRx * 0.27f
                val eyeH = visorRy * 0.26f
                val eyeColor = when {
                    isGirl -> Color.rgb(253, 164, 175)
                    mood == AstmoraCoreMood.Drive -> Color.rgb(52, 211, 153)
                    else -> Color.rgb(103, 232, 249)
                }
                val glowColor = when {
                    isGirl -> Color.argb(115, 251, 113, 133)
                    mood == AstmoraCoreMood.Drive -> Color.argb(95, 16, 185, 129)
                    else -> Color.argb(105, 129, 140, 248)
                }

                for (dir in intArrayOf(-1, 1)) {
                    val ex = dir * eyeOffsetX
                    if (blink) {
                        s.eyePaint.color = eyeColor
                        s.eyePaint.strokeWidth = strokeW * 0.78f
                        canvas.drawLine(ex - eyeW * 0.8f, visorCy, ex + eyeW * 0.8f, visorCy, s.eyePaint)
                    } else {
                        // Subtle outer aurora halo around each eye arc
                        s.path.reset()
                        s.path.moveTo(ex - eyeW, visorCy + eyeH * 0.32f)
                        s.path.quadTo(ex, visorCy - eyeH * 1.05f, ex + eyeW, visorCy + eyeH * 0.32f)

                        s.eyePaint.color = glowColor
                        s.eyePaint.strokeWidth = strokeW * 1.75f
                        canvas.drawPath(s.path, s.eyePaint)

                        s.eyePaint.color = eyeColor
                        s.eyePaint.strokeWidth = strokeW * 0.92f
                        canvas.drawPath(s.path, s.eyePaint)
                    }
                }
            }
        }
    }
}

@Composable
internal fun AstmoraCoreAvatar(
    mood: AstmoraCoreMood,
    modifier: Modifier = Modifier,
    rms: Float = 0f,
    unread: Boolean = false,
    animate: Boolean = mood.isActiveVisual || unread || rms > 0.01f,
    onClick: (() -> Unit)? = null,
) {
    // Only run the continuous phase clock when the avatar is actually active (or has unread/audio),
    // and keep it as State<Float> read inside Canvas so active mode causes 0 recompositions/sec.
    val zeroPhaseState = remember { mutableFloatStateOf(0f) }
    val phaseState: State<Float> = if (animate) {
        val transition = rememberInfiniteTransition(label = "astmora_core_avatar")
        transition.animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 3600, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "core_phase",
        )
    } else {
        zeroPhaseState
    }
    val density = LocalDensity.current.density
    val context = LocalContext.current
    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val clickModifier = if (onClick != null) {
        val interaction = remember { MutableInteractionSource() }
        modifier.clickable(
            interactionSource = interaction,
            indication = null,
            onClick = onClick,
        )
    } else {
        modifier
    }

    ComposeCanvas(modifier = clickModifier) {
        // Read persona & phase state inside draw scope so Compose never recomposes at 120Hz
        val _personaKey = robotProfile.persona.key
        val phase = phaseState.value
        val blink = animate && phase >= 5.88f && phase <= 6.12f
        drawIntoCanvas { canvas ->
            AstmoraCoreCanvasDrawer.drawMiniLivingRobot(
                context = context,
                canvas = canvas.nativeCanvas,
                width = size.width,
                height = size.height,
                density = density,
                mood = mood,
                phase = phase,
                blink = blink,
                rms = rms,
                pressed = false,
                unread = unread,
            )
        }
        if (_personaKey.isEmpty()) Unit
    }
}
