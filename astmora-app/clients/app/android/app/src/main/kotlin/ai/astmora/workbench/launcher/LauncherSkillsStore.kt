package ai.astmora.workbench.launcher

import android.app.NotificationManager
import android.bluetooth.BluetoothManager
import android.content.Context
import android.content.res.Configuration
import android.hardware.camera2.CameraManager
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.util.Locale

@Serializable
internal data class LauncherSkill(
    val id: String,
    val title: String,
    val subtitle: String,
    val command: String,
    val category: String = "自定义",
    val iconKey: String = "sparkles",
    val builtIn: Boolean = false,
)

internal data class LauncherQuickAction(
    val id: String,
    val title: String,
    val subtitle: String,
    val command: String,
    val iconKey: String,
)

internal data class DeviceQuickControlSnapshot(
    val torchOn: Boolean = false,
    val dndOn: Boolean = false,
    val darkModeOn: Boolean = false,
    val wifiOn: Boolean = false,
    val bluetoothOn: Boolean = false,
    val muted: Boolean = false,
)

/**
 * Persistence for user-created custom shortcuts + real live Android hardware state queries.
 * Zero fake hardcoded placeholder skills: only real Astmora server Agents/Plugins and user-defined shortcuts.
 */
internal object LauncherSkillsStore {
    private const val PREFS_NAME = "astmora_launcher_skills"
    private const val KEY_CUSTOM_SKILLS = "custom_skills_json"

    @Volatile
    private var lastKnownTorchOn: Boolean = false

    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
    }

    val quickActions: List<LauncherQuickAction> = listOf(
        LauncherQuickAction("act_torch_on", "手电筒", "开关闪光灯", "打开手电筒", "zap"),
        LauncherQuickAction("act_dnd_on", "勿扰模式", "切换免打扰", "开启勿扰模式", "shield"),
        LauncherQuickAction("act_dark_on", "深色模式", "切换深浅外观", "开启深色模式", "palette"),
        LauncherQuickAction("act_wifi", "Wi-Fi", "开关无线网络", "打开WiFi", "globe"),
        LauncherQuickAction("act_bt", "蓝牙", "开关蓝牙连接", "打开蓝牙", "audio"),
        LauncherQuickAction("act_mute", "静音", "切换静音/响铃", "静音", "bell"),
        LauncherQuickAction("act_notif", "通知中心", "展开状态栏", "展开通知栏", "chevron_down"),
        LauncherQuickAction("act_lock", "锁屏", "立即熄屏上锁", "锁屏", "circle_dot"),
    )

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    /** Returns ONLY real user-defined custom shortcuts (no fake hardcoded defaults). */
    fun loadSkills(context: Context): List<LauncherSkill> {
        val rawCustom = prefs(context).getString(KEY_CUSTOM_SKILLS, "").orEmpty()
        return parseSkillsJson(rawCustom)
    }

    fun addCustomSkill(
        context: Context,
        title: String,
        command: String,
        subtitle: String = "",
        category: String = "快捷指令",
        iconKey: String = "sparkles",
    ): LauncherSkill? {
        val cleanTitle = title.trim()
        val cleanCmd = command.trim()
        if (cleanTitle.isEmpty() || cleanCmd.isEmpty()) return null
        val entry = LauncherSkill(
            id = "custom_${System.currentTimeMillis()}",
            title = cleanTitle.take(18),
            subtitle = subtitle.trim().ifEmpty { cleanCmd.take(26) },
            command = cleanCmd,
            category = category.trim().ifEmpty { "快捷指令" },
            iconKey = iconKey,
            builtIn = false,
        )
        val sp = prefs(context)
        val existing = parseSkillsJson(sp.getString(KEY_CUSTOM_SKILLS, "").orEmpty())
        val updated = (listOf(entry) + existing).take(32)
        sp.edit().putString(KEY_CUSTOM_SKILLS, serializeSkillsJson(updated)).apply()
        return entry
    }

    fun removeSkill(context: Context, skillId: String) {
        val sp = prefs(context)
        val existing = parseSkillsJson(sp.getString(KEY_CUSTOM_SKILLS, "").orEmpty())
        val updated = existing.filterNot { it.id == skillId }
        sp.edit().putString(KEY_CUSTOM_SKILLS, serializeSkillsJson(updated)).apply()
    }

    fun updateTorchState(enabled: Boolean) {
        lastKnownTorchOn = enabled
    }

    /** Reads REAL current hardware & system state from Android services. */
    fun readLiveDeviceSnapshot(context: Context): DeviceQuickControlSnapshot {
        val appCtx = context.applicationContext
        val wifiOn = runCatching {
            val wm = appCtx.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            wm?.isWifiEnabled == true
        }.getOrDefault(false)

        val btOn = runCatching {
            val bm = appCtx.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
            bm?.adapter?.isEnabled == true
        }.getOrDefault(false)

        val dndOn = runCatching {
            val nm = appCtx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            val filter = nm?.currentInterruptionFilter ?: NotificationManager.INTERRUPTION_FILTER_ALL
            filter != NotificationManager.INTERRUPTION_FILTER_ALL &&
                filter != NotificationManager.INTERRUPTION_FILTER_UNKNOWN
        }.getOrDefault(false)

        val darkOn = runCatching {
            (appCtx.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
                Configuration.UI_MODE_NIGHT_YES
        }.getOrDefault(false)

        val muted = runCatching {
            val am = appCtx.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
            val mode = am?.ringerMode ?: AudioManager.RINGER_MODE_NORMAL
            mode != AudioManager.RINGER_MODE_NORMAL
        }.getOrDefault(false)

        return DeviceQuickControlSnapshot(
            torchOn = lastKnownTorchOn,
            dndOn = dndOn,
            darkModeOn = darkOn,
            wifiOn = wifiOn,
            bluetoothOn = btOn,
            muted = muted,
        )
    }

    fun observeTorchState(context: Context, onChanged: (Boolean) -> Unit): () -> Unit {
        val cm = context.applicationContext.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
            ?: return {}
        val callback = object : CameraManager.TorchCallback() {
            override fun onTorchModeChanged(cameraId: String, enabled: Boolean) {
                lastKnownTorchOn = enabled
                onChanged(enabled)
            }
        }
        val registered = runCatching {
            cm.registerTorchCallback(callback, null)
            true
        }.getOrDefault(false)
        if (!registered) return {}
        return { runCatching { cm.unregisterTorchCallback(callback) } }
    }

    fun toggleSilentRinger(context: Context, enableMute: Boolean): LocalCommandOutcome {
        val am = context.applicationContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
            ?: return LocalCommandOutcome(handled = true, ok = false, message = "无法访问音频服务")
        return runCatching {
            if (enableMute) {
                am.ringerMode = AudioManager.RINGER_MODE_SILENT
                LocalCommandOutcome(handled = true, ok = true, message = "已切换为静音")
            } else {
                am.ringerMode = AudioManager.RINGER_MODE_NORMAL
                LocalCommandOutcome(handled = true, ok = true, message = "已恢复响铃")
            }
        }.getOrElse {
            // Fallback to media volume mute when DND policy blocks ringerMode change
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                runCatching {
                    am.adjustStreamVolume(
                        AudioManager.STREAM_MUSIC,
                        if (enableMute) AudioManager.ADJUST_MUTE else AudioManager.ADJUST_UNMUTE,
                        0,
                    )
                    LocalCommandOutcome(
                        handled = true,
                        ok = true,
                        message = if (enableMute) "已静音媒体音量" else "已取消媒体静音",
                    )
                }.getOrElse {
                    LocalCommandOutcome(handled = true, ok = false, message = "静音切换需要勿扰权限")
                }
            } else {
                LocalCommandOutcome(handled = true, ok = false, message = "静音切换失败")
            }
        }
    }

    internal fun filterSkills(skills: List<LauncherSkill>, query: String): List<LauncherSkill> {
        val q = query.trim().lowercase(Locale.ROOT)
        if (q.isEmpty()) return skills
        return skills.filter { skill ->
            skill.title.lowercase(Locale.ROOT).contains(q) ||
                skill.subtitle.lowercase(Locale.ROOT).contains(q) ||
                skill.command.lowercase(Locale.ROOT).contains(q) ||
                skill.category.lowercase(Locale.ROOT).contains(q) ||
                ChinesePinyinIndex.matchesPinyinQuery(skill.title, q)
        }
    }

    internal fun filterQuickActions(query: String): List<LauncherQuickAction> {
        val q = query.trim().lowercase(Locale.ROOT)
        if (q.isEmpty()) return quickActions
        return quickActions.filter { act ->
            act.title.lowercase(Locale.ROOT).contains(q) ||
                act.subtitle.lowercase(Locale.ROOT).contains(q) ||
                act.command.lowercase(Locale.ROOT).contains(q) ||
                ChinesePinyinIndex.matchesPinyinQuery(act.title, q)
        }
    }

    internal fun parseSkillsJson(raw: String): List<LauncherSkill> {
        if (raw.isBlank()) return emptyList()
        return runCatching { json.decodeFromString<List<LauncherSkill>>(raw) }.getOrDefault(emptyList())
    }

    internal fun serializeSkillsJson(skills: List<LauncherSkill>): String =
        runCatching { json.encodeToString(skills) }.getOrDefault("[]")
}
