package ai.astmora.workbench.launcher

import android.content.Context
import android.media.AudioManager
import ai.astmora.control.AndroidControlExecutor
import ai.astmora.workbench.AstmoraAccessibilityService
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.util.Locale

internal sealed interface LocalLauncherAction {
    data class OpenApp(val app: LauncherAppEntry) : LocalLauncherAction
    data class ForceStopApp(val app: LauncherAppEntry) : LocalLauncherAction
    data class SystemAction(val action: String, val label: String) : LocalLauncherAction
    data class SystemToggle(val toggle: RootSystemToggle, val enabled: Boolean) : LocalLauncherAction
    data class SetTorch(val enabled: Boolean) : LocalLauncherAction
    data class SetVolume(val levelPercent: Int, val stream: String = "music") : LocalLauncherAction
    data class SetBrightness(val levelPercent: Int) : LocalLauncherAction
    data class SetAlarm(val hour: Int, val minute: Int, val label: String = "") : LocalLauncherAction
    data class SetTimer(val seconds: Int, val label: String = "") : LocalLauncherAction
    data class OpenUrl(val url: String) : LocalLauncherAction
}

internal data class LocalCommandOutcome(
    val handled: Boolean,
    val ok: Boolean,
    val message: String,
)

/**
 * Deterministic zero-latency on-device atomic router for common phone actions:
 * app launches, flashlight, volume, brightness, alarms, timers, URLs, and system navigation.
 * Never hijacks complex multi-step GUI tasks so the Phone Agent can handle them end-to-end.
 */
internal object LauncherLocalCommandRouter {
    private val OPEN_PREFIXES = listOf("帮我打开", "请打开", "打开", "启动", "运行", "进入", "open ", "launch ")
    private val FORCE_STOP_PREFIXES = listOf("强行停止", "强制关闭", "彻底关闭", "强停", "杀掉", "关闭后台", "停止运行", "结束")
    private val MULTI_STEP_HINTS = listOf(
        "搜索", "查", "找", "总结", "发给", "发送", "回复", "并且", "然后", "接着",
        "告诉", "点外卖", "下单", "播放", "翻译", "截图", "帮我问", "看看", "刷",
        "导航", "路线", "打车", "比价", "购买", "点一杯", "点杯",
    )

    private val ALARM_REGEX = Regex("""(\d{1,2})\s*(?:点|:|：)\s*(\d{1,2})?\s*分?""")
    private val TIMER_REGEX = Regex("""(\d{1,3})\s*(小时|分钟|分|秒钟|秒)""")
    private val PERCENT_REGEX = Regex("""(\d{1,3})\s*%?""")

    fun parseLocalAction(
        rawText: String,
        apps: List<LauncherAppEntry>,
    ): LocalLauncherAction? {
        val trimmed = rawText.trim().trimEnd('。', '！', '!', '.', '，', ',')
        if (trimmed.isEmpty()) return null
        val lower = trimmed.lowercase(Locale.ROOT)

        // 1. System navigation shortcuts
        when (lower) {
            "锁屏", "锁定屏幕", "关屏", "息屏", "lock" ->
                return LocalLauncherAction.SystemAction("lock", "锁屏")
            "下拉通知栏", "打开通知栏", "通知栏", "看通知", "notifications" ->
                return LocalLauncherAction.SystemAction("notifications", "展开通知栏")
            "最近任务", "多任务", "任务列表", "recents" ->
                return LocalLauncherAction.SystemAction("recents", "打开最近任务")
            "返回", "后退", "back" ->
                return LocalLauncherAction.SystemAction("back", "返回上一页")
            "返回桌面", "回到桌面", "回桌面", "home" ->
                return LocalLauncherAction.SystemAction("home", "返回桌面")
        }

        // 2. Flashlight / Torch
        if (trimmed.contains("手电筒") || lower.contains("flashlight") || lower.contains("torch")) {
            val turnOff = trimmed.contains("关") || lower.contains("off")
            return LocalLauncherAction.SetTorch(!turnOff)
        }

        // 2b. Root-powered instant system toggles (Wi-Fi, Mobile Data, Bluetooth, Airplane, DND, Dark Mode, Power Saver, Auto-Rotate)
        parseSystemToggle(trimmed, lower)?.let { return it }

        // 3. Alarm (e.g., "定明天早上8点闹钟", "设7点30分闹钟")
        if (trimmed.contains("闹钟")) {
            val m = ALARM_REGEX.find(trimmed)
            if (m != null) {
                var hour = m.groupValues[1].toIntOrNull() ?: -1
                val minute = m.groupValues[2].toIntOrNull() ?: 0
                if ((trimmed.contains("下午") || trimmed.contains("晚上") || trimmed.contains("今晚")) && hour in 1..11) {
                    hour += 12
                }
                if (hour in 0..23 && minute in 0..59) {
                    return LocalLauncherAction.SetAlarm(hour, minute, "Astmora 闹钟")
                }
            }
        }

        // 4. Timer / Countdown (e.g., "倒计时5分钟", "10分钟后提醒我", "1小时后提醒我")
        if (trimmed.contains("倒计时") || trimmed.contains("计时") ||
            trimmed.contains("小时后提醒") || trimmed.contains("分钟后提醒") || trimmed.contains("秒后提醒")
        ) {
            val m = TIMER_REGEX.find(trimmed)
            if (m != null) {
                val n = m.groupValues[1].toIntOrNull() ?: 0
                val unit = m.groupValues[2]
                val secs = when (unit) {
                    "小时" -> n * 3600
                    "分钟", "分" -> n * 60
                    else -> n
                }
                if (secs in 1..86400) {
                    return LocalLauncherAction.SetTimer(secs, trimmed.take(24))
                }
            }
        }

        // 5. Volume & Mute
        if (trimmed == "静音" || trimmed == "关闭声音" || lower == "mute") {
            return LocalLauncherAction.SetVolume(0)
        }
        if (trimmed.contains("音量") || trimmed.contains("声音")) {
            val pct = PERCENT_REGEX.find(trimmed)?.groupValues?.get(1)?.toIntOrNull()
            when {
                pct != null -> return LocalLauncherAction.SetVolume(pct.coerceIn(0, 100))
                trimmed.contains("最大") || trimmed.contains("拉满") -> return LocalLauncherAction.SetVolume(100)
                trimmed.contains("最小") || trimmed.contains("静音") -> return LocalLauncherAction.SetVolume(0)
                trimmed.contains("大") || trimmed.contains("高") || trimmed.contains("加") ->
                    return LocalLauncherAction.SystemAction("volume_up", "调大音量")
                trimmed.contains("小") || trimmed.contains("低") || trimmed.contains("减") ->
                    return LocalLauncherAction.SystemAction("volume_down", "调小音量")
            }
        }

        // 6. Brightness
        if (trimmed.contains("亮度")) {
            val pct = PERCENT_REGEX.find(trimmed)?.groupValues?.get(1)?.toIntOrNull()
            when {
                pct != null -> return LocalLauncherAction.SetBrightness(pct.coerceIn(1, 100))
                trimmed.contains("最亮") || trimmed.contains("最大") -> return LocalLauncherAction.SetBrightness(100)
                trimmed.contains("最暗") || trimmed.contains("最低") -> return LocalLauncherAction.SetBrightness(12)
                trimmed.contains("调亮") || trimmed.contains("调高") -> return LocalLauncherAction.SetBrightness(80)
                trimmed.contains("调暗") || trimmed.contains("调低") -> return LocalLauncherAction.SetBrightness(28)
            }
        }

        // 7. Direct URL
        if (lower.startsWith("http://") || lower.startsWith("https://")) {
            return LocalLauncherAction.OpenUrl(trimmed)
        }

        // 8. Never hijack multi-step AI tasks like "打开高德导航去机场" / "打开百度搜索今天天气并总结"
        if (MULTI_STEP_HINTS.any { trimmed.contains(it) }) {
            return null
        }

        val forceStopPrefix = FORCE_STOP_PREFIXES.firstOrNull { trimmed.startsWith(it) }
        if (forceStopPrefix != null) {
            val rawTarget = trimmed.substring(forceStopPrefix.length)
                .removeSuffix("后台")
                .removeSuffix("进程")
                .trim()
            if (rawTarget.isNotEmpty() && rawTarget.length <= 24) {
                val matched = findBestAppMatch(apps, rawTarget)
                if (matched != null && !matched.isSelf) {
                    return LocalLauncherAction.ForceStopApp(matched)
                }
            }
        }

        val prefix = OPEN_PREFIXES.firstOrNull { lower.startsWith(it) }
        if (prefix != null) {
            val target = trimmed.substring(prefix.length).trim()
            if (target.isEmpty() || target.length > 24) return null
            val matched = findBestAppMatch(apps, target) ?: return null
            return LocalLauncherAction.OpenApp(matched)
        }

        val exact = findExactAppMatch(apps, trimmed) ?: return null
        return LocalLauncherAction.OpenApp(exact)
    }

    private fun findExactAppMatch(apps: List<LauncherAppEntry>, query: String): LauncherAppEntry? {
        val q = query.trim().lowercase(Locale.ROOT)
        if (q.isEmpty()) return null
        return apps.firstOrNull { entry ->
            entry.label.trim().lowercase(Locale.ROOT) == q ||
                LauncherAppRepository.CHINESE_APP_ALIASES[entry.packageName].orEmpty()
                    .any { it.lowercase(Locale.ROOT) == q }
        }
    }

    private fun findBestAppMatch(apps: List<LauncherAppEntry>, target: String): LauncherAppEntry? {
        findExactAppMatch(apps, target)?.let { return it }
        val candidates = LauncherAppRepository.filterApps(apps, target)
        if (candidates.isEmpty()) return null
        val q = target.trim().lowercase(Locale.ROOT)
        return candidates.minByOrNull { entry ->
            val label = entry.label.trim().lowercase(Locale.ROOT)
            when {
                label == q -> 0
                label.startsWith(q) -> 1
                LauncherAppRepository.CHINESE_APP_ALIASES[entry.packageName].orEmpty()
                    .any { it.equals(q, ignoreCase = true) } -> 1
                else -> 2 + label.length
            }
        }
    }

    private fun parseSystemToggle(trimmed: String, lower: String): LocalLauncherAction.SystemToggle? {
        // Guard against multi-clause commands like "打开蓝牙并连接耳机然后放歌"
        if (trimmed.length > 16 || MULTI_STEP_HINTS.any { trimmed.contains(it) }) return null
        val isOff = trimmed.contains("关") || trimmed.contains("禁") || trimmed.contains("停") ||
            trimmed.contains("退出") || trimmed.contains("锁定竖屏") || lower.contains("off") || lower.contains("disable")
        val isOn = trimmed.contains("开") || trimmed.contains("启") || trimmed.contains("切") ||
            lower.contains("on") || lower.contains("enable")

        return when {
            lower.contains("wifi") || lower.contains("wi-fi") || trimmed.contains("无线网") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.Wifi, !isOff) else null
            trimmed.contains("移动数据") || trimmed.contains("蜂窝") || trimmed.contains("流量") || lower.contains("5g") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.MobileData, !isOff) else null
            trimmed.contains("蓝牙") || lower.contains("bluetooth") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.Bluetooth, !isOff) else null
            trimmed.contains("飞行模式") || lower.contains("airplane") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.Airplane, !isOff) else null
            trimmed.contains("勿扰") || trimmed.contains("免打扰") || lower.contains("dnd") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.Dnd, !isOff) else null
            trimmed.contains("深色模式") || trimmed.contains("暗黑模式") || trimmed.contains("夜间模式") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.DarkMode, !isOff) else null
            trimmed.contains("浅色模式") || trimmed.contains("日间模式") ->
                LocalLauncherAction.SystemToggle(RootSystemToggle.DarkMode, false)
            trimmed.contains("省电模式") || trimmed.contains("低电量模式") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.BatterySaver, !isOff) else null
            trimmed.contains("自动旋转") ->
                if (isOn || isOff) LocalLauncherAction.SystemToggle(RootSystemToggle.AutoRotate, !isOff) else null
            trimmed.contains("锁定竖屏") || trimmed.contains("固定竖屏") ->
                LocalLauncherAction.SystemToggle(RootSystemToggle.AutoRotate, false)
            else -> null
        }
    }

    suspend fun executeAsync(context: Context, action: LocalLauncherAction): LocalCommandOutcome =
        withContext(Dispatchers.IO) { execute(context, action) }

    fun execute(context: Context, action: LocalLauncherAction): LocalCommandOutcome {
        val executor = AndroidControlExecutor(context.applicationContext)
        return when (action) {
            is LocalLauncherAction.OpenApp -> {
                val launched = LauncherAppRepository.launchApp(context, action.app)
                LocalCommandOutcome(
                    handled = true,
                    ok = launched,
                    message = if (launched) "已打开「${action.app.label}」" else "无法启动「${action.app.label}」",
                )
            }
            is LocalLauncherAction.ForceStopApp -> {
                val res = RootSystemBridge.forceStopAppBlocking(action.app.packageName, context.packageName)
                LocalCommandOutcome(
                    handled = true,
                    ok = res.ok,
                    message = if (res.ok) {
                        "已通过 Root 彻底停止「${action.app.label}」"
                    } else {
                        "强停「${action.app.label}」需要 Root 授权：${res.error}"
                    },
                )
            }
            is LocalLauncherAction.SystemToggle -> {
                val res = RootSystemBridge.executeSystemToggleBlocking(action.toggle, action.enabled)
                val verb = if (action.enabled) "打开" else "关闭"
                LocalCommandOutcome(
                    handled = true,
                    ok = res.ok,
                    message = if (res.ok) {
                        "已${verb}${action.toggle.label}"
                    } else {
                        "${verb}${action.toggle.label}需要 Root 授权：${res.error}"
                    },
                )
            }
            is LocalLauncherAction.SystemAction -> {
                val ok = when (action.action) {
                    "notifications" -> AstmoraLauncherController.expandNotifications(context)
                    "lock" -> AstmoraLauncherController.lockScreen() || RootSystemBridge.lockScreenBlocking().ok
                    "volume_up", "volume_down" -> {
                        val am = context.applicationContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
                        if (am != null) {
                            val dir = if (action.action == "volume_up") {
                                AudioManager.ADJUST_RAISE
                            } else {
                                AudioManager.ADJUST_LOWER
                            }
                            am.adjustStreamVolume(AudioManager.STREAM_MUSIC, dir, AudioManager.FLAG_SHOW_UI)
                            true
                        } else {
                            false
                        }
                    }
                    else -> AstmoraAccessibilityService.performAction(action.action)
                }
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) "已执行：${action.label}" else "执行「${action.label}」需开启无障碍或 Root 授权",
                )
            }
            is LocalLauncherAction.SetTorch -> {
                val resp = executor.execute("torch.set", JSONObject().put("enabled", action.enabled))
                val ok = resp.optBoolean("ok", false)
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) {
                        if (action.enabled) "已打开手电筒" else "已关闭手电筒"
                    } else {
                        resp.optString("error", "控制手电筒失败")
                    },
                )
            }
            is LocalLauncherAction.SetVolume -> {
                val resp = executor.execute(
                    "volume.set",
                    JSONObject().put("level", action.levelPercent).put("stream", action.stream),
                )
                val ok = resp.optBoolean("ok", false)
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) "媒体音量已调至 ${resp.optInt("level", action.levelPercent)}%" else resp.optString("error", "调节音量失败"),
                )
            }
            is LocalLauncherAction.SetBrightness -> {
                val resp = executor.execute("brightness.set", JSONObject().put("level", action.levelPercent))
                val ok = resp.optBoolean("ok", false)
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) "屏幕亮度已调至 ${action.levelPercent}%" else resp.optString("error", "调节亮度失败"),
                )
            }
            is LocalLauncherAction.SetAlarm -> {
                val resp = executor.execute(
                    "alarm.set",
                    JSONObject()
                        .put("hour", action.hour)
                        .put("minute", action.minute)
                        .put("message", action.label),
                )
                val ok = resp.optBoolean("ok", false)
                val hh = action.hour.toString().padStart(2, '0')
                val mm = action.minute.toString().padStart(2, '0')
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) "已设好 $hh:$mm 的闹钟" else resp.optString("error", "设置闹钟失败"),
                )
            }
            is LocalLauncherAction.SetTimer -> {
                val resp = executor.execute(
                    "timer.set",
                    JSONObject()
                        .put("seconds", action.seconds)
                        .put("message", action.label),
                )
                val ok = resp.optBoolean("ok", false)
                val label = when {
                    action.seconds >= 3600 && action.seconds % 3600 == 0 -> "${action.seconds / 3600} 小时"
                    action.seconds >= 60 && action.seconds % 60 == 0 -> "${action.seconds / 60} 分钟"
                    else -> "${action.seconds} 秒"
                }
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) "已启动 $label 倒计时" else resp.optString("error", "启动倒计时失败"),
                )
            }
            is LocalLauncherAction.OpenUrl -> {
                val resp = executor.execute("url.open", JSONObject().put("url", action.url))
                val ok = resp.optBoolean("ok", false)
                LocalCommandOutcome(
                    handled = true,
                    ok = ok,
                    message = if (ok) "已打开链接" else resp.optString("error", "打开链接失败"),
                )
            }
        }
    }
}
