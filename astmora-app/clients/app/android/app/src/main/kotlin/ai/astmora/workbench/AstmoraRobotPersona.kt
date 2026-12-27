package ai.astmora.workbench

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.PI
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

internal enum class AstmoraRobotPersona(
    val key: String,
    val displayName: String,
    val shortBadge: String,
    val accentArgb: Int,
    val glowArgb: Int,
) {
    Boy("boy", "小墨 · 男款", "小墨", 0xFF38BDF8.toInt(), 0x5538BDF8),
    Girl("girl", "小柠 · 女款", "小柠", 0xFFFB7185.toInt(), 0x55FB7185);

    companion object {
        fun fromKey(raw: String?): AstmoraRobotPersona =
            if (raw?.trim()?.equals("girl", ignoreCase = true) == true) Girl else Boy
    }
}

internal data class AstmoraRobotProfile(
    val persona: AstmoraRobotPersona = AstmoraRobotPersona.Boy,
    val sfxEnabled: Boolean = true,
    val voiceStyle: String = "cute_robot",
    val ttsVoice: String = "Dylan",
) {
    val isGirl: Boolean get() = persona == AstmoraRobotPersona.Girl
}

internal enum class AstmoraRobotSfxKind {
    Greet,
    Listen,
    Thinking,
    Click,
    Type,
    Done,
    Sleep,
}

/**
 * Synced multi-device Robot Companion Profile Store (Boy "小墨" / Girl "小柠" + Cute SFX + Voice Style).
 * Persists locally in SharedPreferences for instant cold-start rendering and syncs bidirectionally
 * with `/api/robot/profile` on the active Astmora server so Phone, Desktop, and Web stay unified.
 */
internal object AstmoraRobotProfileStore {
    private const val PREFS_NAME = "astmora_robot_profile_prefs"
    private const val KEY_PERSONA = "persona"
    private const val KEY_SFX = "sfx_enabled"
    private const val KEY_STYLE = "voice_style"
    private const val KEY_TTS_VOICE = "tts_voice"

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val http = OkHttpClient.Builder()
        .connectTimeout(4, TimeUnit.SECONDS)
        .readTimeout(6, TimeUnit.SECONDS)
        .build()

    private val _profile = MutableStateFlow(AstmoraRobotProfile())
    val profile: StateFlow<AstmoraRobotProfile> = _profile.asStateFlow()

    @Volatile
    private var initialized = false

    val current: AstmoraRobotProfile
        get() = _profile.value

    @JvmStatic
    fun ensureLoaded(context: Context) {
        if (initialized) return
        initialized = true
        val sp = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val p = AstmoraRobotPersona.fromKey(sp.getString(KEY_PERSONA, "boy"))
        val sfx = sp.getBoolean(KEY_SFX, true)
        val style = sp.getString(KEY_STYLE, "cute_robot") ?: "cute_robot"
        val voice = sp.getString(KEY_TTS_VOICE, if (p == AstmoraRobotPersona.Girl) "Serena" else "Dylan")
            ?: if (p == AstmoraRobotPersona.Girl) "Serena" else "Dylan"
        _profile.value = AstmoraRobotProfile(p, sfx, style, voice)
    }

    private fun saveLocal(context: Context, next: AstmoraRobotProfile) {
        val personaChanged = _profile.value.persona != next.persona
        _profile.value = next
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_PERSONA, next.persona.key)
            .putBoolean(KEY_SFX, next.sfxEnabled)
            .putString(KEY_STYLE, next.voiceStyle)
            .putString(KEY_TTS_VOICE, next.ttsVoice)
            .apply()
        if (personaChanged) {
            AstmoraOverlayService.onCoreStyleChanged()
        }
    }

    @JvmStatic
    fun refreshFromServer(context: Context) {
        ensureLoaded(context)
        val appCtx = context.applicationContext
        scope.launch {
            val base = runCatching {
                ServerEndpointStore.init(appCtx)
                ServerEndpointStore.activeBaseUrl(appCtx).trim().trimEnd('/')
            }.getOrDefault("")
            if (base.isEmpty()) return@launch
            runCatching {
                val req = Request.Builder().url("$base/api/robot/profile").get().build()
                http.newCall(req).execute().use { resp ->
                    if (!resp.isSuccessful) return@use
                    val raw = resp.body?.string()?.trim().orEmpty()
                    if (raw.isEmpty()) return@use
                    val obj = JSONObject(raw)
                    val cur = _profile.value
                    val next = AstmoraRobotProfile(
                        persona = AstmoraRobotPersona.fromKey(obj.optString("persona", cur.persona.key)),
                        sfxEnabled = obj.optBoolean("sfx_enabled", cur.sfxEnabled),
                        voiceStyle = obj.optString("voice_style", cur.voiceStyle).ifBlank { cur.voiceStyle },
                        ttsVoice = obj.optString("tts_voice", cur.ttsVoice).ifBlank { cur.ttsVoice },
                    )
                    saveLocal(appCtx, next)
                }
            }
        }
    }

    fun togglePersona(context: Context, muted: Boolean = false) {
        ensureLoaded(context)
        val appCtx = context.applicationContext
        val cur = _profile.value
        val nextPersona = if (cur.isGirl) AstmoraRobotPersona.Boy else AstmoraRobotPersona.Girl
        val nextVoice = if (nextPersona == AstmoraRobotPersona.Girl) "Serena" else "Dylan"
        val next = cur.copy(persona = nextPersona, ttsVoice = nextVoice)
        saveLocal(appCtx, next)
        if (!muted && next.sfxEnabled) {
            AstmoraRobotSfx.play(AstmoraRobotSfxKind.Greet, next.isGirl)
        }
        pushToServer(appCtx, JSONObject().apply {
            put("persona", nextPersona.key)
            put("sync_voice", true)
        })
    }

    fun toggleSfx(context: Context, muted: Boolean = false) {
        ensureLoaded(context)
        val appCtx = context.applicationContext
        val cur = _profile.value
        val next = cur.copy(sfxEnabled = !cur.sfxEnabled)
        saveLocal(appCtx, next)
        if (!muted && next.sfxEnabled) {
            AstmoraRobotSfx.play(AstmoraRobotSfxKind.Greet, next.isGirl)
        }
        pushToServer(appCtx, JSONObject().apply {
            put("sfx_enabled", next.sfxEnabled)
        })
    }

    private fun pushToServer(context: Context, payload: JSONObject) {
        scope.launch {
            val base = runCatching {
                ServerEndpointStore.init(context)
                ServerEndpointStore.activeBaseUrl(context).trim().trimEnd('/')
            }.getOrDefault("")
            if (base.isEmpty()) return@launch
            runCatching {
                val body = payload.toString().toRequestBody("application/json; charset=utf-8".toMediaType())
                val req = Request.Builder().url("$base/api/robot/profile").post(body).build()
                http.newCall(req).execute().use { resp ->
                    if (!resp.isSuccessful) return@use
                    val raw = resp.body?.string()?.trim().orEmpty()
                    if (raw.isEmpty()) return@use
                    val obj = JSONObject(raw).optJSONObject("profile") ?: return@use
                    val cur = _profile.value
                    saveLocal(
                        context,
                        AstmoraRobotProfile(
                            persona = AstmoraRobotPersona.fromKey(obj.optString("persona", cur.persona.key)),
                            sfxEnabled = obj.optBoolean("sfx_enabled", cur.sfxEnabled),
                            voiceStyle = obj.optString("voice_style", cur.voiceStyle).ifBlank { cur.voiceStyle },
                            ttsVoice = obj.optString("tts_voice", cur.ttsVoice).ifBlank { cur.ttsVoice },
                        ),
                    )
                }
            }
        }
    }
}

/**
 * Zero-latency pure-Kotlin 24 kHz PCM16 cute-robot vocalization chirp synthesizer
 * (Astro Bot / WALL-E / EVE style harmonic glissando chirps) played on a dedicated IO thread.
 */
internal object AstmoraRobotSfx {
    private const val SAMPLE_RATE = 24_000
    private val executor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "astmora-robot-sfx").apply { isDaemon = true }
    }
    private val lastPlayedMs = AtomicLong(0L)

    private data class ChirpNote(
        val startS: Double,
        val durS: Double,
        val f0Hz: Double,
        val f1Hz: Double,
        val gain: Double,
    )

    private fun notesFor(kind: AstmoraRobotSfxKind, isGirl: Boolean): List<ChirpNote> =
        if (isGirl) {
            when (kind) {
                AstmoraRobotSfxKind.Greet -> listOf(
                    ChirpNote(0.00, 0.075, 740.0, 988.0, 0.22),
                    ChirpNote(0.068, 0.115, 988.0, 1318.0, 0.24),
                )
                AstmoraRobotSfxKind.Listen -> listOf(
                    ChirpNote(0.00, 0.065, 660.0, 880.0, 0.18),
                    ChirpNote(0.055, 0.095, 988.0, 1245.0, 0.22),
                )
                AstmoraRobotSfxKind.Thinking -> listOf(
                    ChirpNote(0.00, 0.065, 698.0, 784.0, 0.14),
                    ChirpNote(0.075, 0.085, 784.0, 932.0, 0.15),
                )
                AstmoraRobotSfxKind.Click -> listOf(
                    ChirpNote(0.00, 0.052, 920.0, 1280.0, 0.13),
                )
                AstmoraRobotSfxKind.Type -> listOf(
                    ChirpNote(0.00, 0.032, 980.0, 1120.0, 0.10),
                    ChirpNote(0.038, 0.032, 1120.0, 1280.0, 0.10),
                    ChirpNote(0.076, 0.036, 1040.0, 1360.0, 0.11),
                )
                AstmoraRobotSfxKind.Done -> listOf(
                    ChirpNote(0.00, 0.065, 784.0, 880.0, 0.18),
                    ChirpNote(0.060, 0.065, 988.0, 1046.0, 0.19),
                    ChirpNote(0.120, 0.125, 1175.0, 1397.0, 0.22),
                )
                AstmoraRobotSfxKind.Sleep -> listOf(
                    ChirpNote(0.00, 0.095, 880.0, 698.0, 0.16),
                    ChirpNote(0.090, 0.135, 659.0, 494.0, 0.15),
                )
            }
        } else {
            when (kind) {
                AstmoraRobotSfxKind.Greet -> listOf(
                    ChirpNote(0.00, 0.075, 587.0, 784.0, 0.22),
                    ChirpNote(0.068, 0.115, 784.0, 1046.0, 0.24),
                )
                AstmoraRobotSfxKind.Listen -> listOf(
                    ChirpNote(0.00, 0.065, 523.0, 698.0, 0.18),
                    ChirpNote(0.055, 0.095, 784.0, 988.0, 0.22),
                )
                AstmoraRobotSfxKind.Thinking -> listOf(
                    ChirpNote(0.00, 0.065, 554.0, 622.0, 0.14),
                    ChirpNote(0.075, 0.085, 622.0, 740.0, 0.15),
                )
                AstmoraRobotSfxKind.Click -> listOf(
                    ChirpNote(0.00, 0.052, 730.0, 1020.0, 0.13),
                )
                AstmoraRobotSfxKind.Type -> listOf(
                    ChirpNote(0.00, 0.032, 780.0, 890.0, 0.10),
                    ChirpNote(0.038, 0.032, 890.0, 1015.0, 0.10),
                    ChirpNote(0.076, 0.036, 825.0, 1080.0, 0.11),
                )
                AstmoraRobotSfxKind.Done -> listOf(
                    ChirpNote(0.00, 0.065, 622.0, 698.0, 0.18),
                    ChirpNote(0.060, 0.065, 784.0, 830.0, 0.19),
                    ChirpNote(0.120, 0.125, 932.0, 1109.0, 0.22),
                )
                AstmoraRobotSfxKind.Sleep -> listOf(
                    ChirpNote(0.00, 0.095, 698.0, 554.0, 0.16),
                    ChirpNote(0.090, 0.135, 523.0, 392.0, 0.15),
                )
            }
        }

    fun synthesizePcm16(kind: AstmoraRobotSfxKind, isGirl: Boolean): ShortArray {
        val notes = notesFor(kind, isGirl)
        val totalS = notes.maxOf { it.startS + it.durS } + 0.025
        val totalSamples = (totalS * SAMPLE_RATE).toInt().coerceAtLeast(1)
        val mix = DoubleArray(totalSamples)

        for (note in notes) {
            val i0 = (note.startS * SAMPLE_RATE).roundToInt()
            val len = (note.durS * SAMPLE_RATE).roundToInt().coerceAtLeast(1)
            var phase = 0.0
            for (j in 0 until len) {
                val idx = i0 + j
                if (idx >= totalSamples) break
                val u = j.toDouble() / (len - 1).coerceAtLeast(1).toDouble()
                val glide = 1.0 - (1.0 - u) * (1.0 - u)
                val freq = note.f0Hz + (note.f1Hz - note.f0Hz) * glide
                phase += 2.0 * PI * freq / SAMPLE_RATE.toDouble()

                val attack = (u / 0.14).coerceAtMost(1.0)
                val attackSmooth = attack * attack * (3.0 - 2.0 * attack)
                val decay = ((1.0 - u) / 0.86).coerceIn(0.0, 1.0).pow(1.55)
                val env = attackSmooth * decay

                val shimmer = sin(phase * 2.0) * 0.20 + sin(phase * 3.0) * 0.05
                mix[idx] += (sin(phase) + shimmer) * env * note.gain
            }
        }

        return ShortArray(totalSamples) { i ->
            (mix[i].coerceIn(-0.92, 0.92) * 32767.0).roundToInt().toShort()
        }
    }

    fun play(kind: AstmoraRobotSfxKind, isGirl: Boolean) {
        val now = System.currentTimeMillis()
        val prev = lastPlayedMs.get()
        if (now - prev < 85L || !lastPlayedMs.compareAndSet(prev, now)) return

        executor.execute {
            runCatching {
                val samples = synthesizePcm16(kind, isGirl)
                val byteLen = samples.size * 2
                val minBuf = AudioTrack.getMinBufferSize(
                    SAMPLE_RATE,
                    AudioFormat.CHANNEL_OUT_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                ).coerceAtLeast(byteLen)
                val track = AudioTrack.Builder()
                    .setAudioAttributes(
                        AudioAttributes.Builder()
                            // Use USAGE_MEDIA so chirps follow normal media volume instead of
                            // STREAM_SYSTEM (which can be 1/16 or silenced on BT A2DP / vibrate mode).
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                            .build(),
                    )
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(SAMPLE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                            .build(),
                    )
                    .setBufferSizeInBytes(minBuf)
                    .setTransferMode(AudioTrack.MODE_STATIC)
                    .build()
                try {
                    track.write(samples, 0, samples.size)
                    track.play()
                    val playMs = (samples.size * 1000L / SAMPLE_RATE) + 35L
                    Thread.sleep(playMs)
                } finally {
                    runCatching { track.stop() }
                    runCatching { track.release() }
                }
            }
        }
    }
}
