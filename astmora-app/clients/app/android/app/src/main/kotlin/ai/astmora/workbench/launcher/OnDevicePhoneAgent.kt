package ai.astmora.workbench.launcher

import android.content.Context
import android.os.SystemClock
import android.view.Display
import ai.astmora.control.AndroidControlExecutor
import ai.astmora.control.ControlShellBootstrapper
import ai.astmora.workbench.AstmoraAccessibilityService
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import okhttp3.ConnectionPool
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale
import java.util.concurrent.TimeUnit

internal data class PhoneAgentRunState(
    val running: Boolean = false,
    val goal: String = "",
    val stepIndex: Int = 0,
    val maxSteps: Int = 12,
    val progressPercent: Int = 0,
    val phaseIndex: Int = 0, // 0=规划, 1=启动, 2=操控, 3=校验, 4=完成
    val statusText: String = "",
    val displayId: Int = Display.DEFAULT_DISPLAY,
    val virtualPkg: String = "",
    val virtualLabel: String = "",
    val pendingConfirmSummary: String? = null,
    val lastResult: String = "",
    val lastOk: Boolean = true,
    val stepLog: List<String> = emptyList(),
)

internal sealed interface PhoneAgentDecision {
    data class OpenApp(val app: String, val reason: String) : PhoneAgentDecision
    data class Tap(val x: Int, val y: Int, val reason: String) : PhoneAgentDecision
    data class LongPress(val x: Int, val y: Int, val reason: String) : PhoneAgentDecision
    data class TypeText(
        val text: String,
        val clear: Boolean,
        val submit: Boolean = false,
        val reason: String,
    ) : PhoneAgentDecision
    data class Swipe(val direction: String, val reason: String) : PhoneAgentDecision
    data class Key(val op: String, val reason: String) : PhoneAgentDecision
    data class SystemToggle(val toggle: RootSystemToggle, val enabled: Boolean, val reason: String) : PhoneAgentDecision
    data class ShowVirtual(val reason: String) : PhoneAgentDecision
    data class Wait(val ms: Long, val reason: String) : PhoneAgentDecision
    data class Confirm(val summary: String) : PhoneAgentDecision
    data class Done(val reply: String) : PhoneAgentDecision
    data class Fail(val reason: String) : PhoneAgentDecision
}

private data class FastObserveResult(
    val screen: JSONObject,
    val tierLabel: String,
    val elapsedMs: Long,
)

/**
 * Turbo On-Device Phone GUI Agent loop:
 * - Step-0 Pre-Launch: detects target app from the goal ("打开高德搜咖啡") and launches immediately
 *   with zero LLM round-trip, polling foreground readiness every 100ms instead of blind sleeps.
 * - 3-Tier Adaptive Observe:
 *     1) Pure Accessibility Tree (`ui.snapshot`, ~15-25ms, zero screenshot, zero OCR) whenever >= 4
 *        labeled controls exist and vision mode is off.
 *     2) Vision Fast Capture (`ui.capture` 640px JPEG, skips redundant local ML Kit OCR) when vision mode is on.
 *     3) Local ML Kit OCR fallback (`ui.screen`) ONLY when Accessibility tree is blind/sparse.
 * - Multi-Step Micro-Batching: executes up to 4 safe consecutive steps from ONE LLM response
 *   (e.g. Tap search box + Type query + Enter) with adaptive 90-260ms settle delays.
 * - Safety Gate: intercepts payment/transfer/order/send/delete actions via Top Dynamic Capsule confirmation.
 */
internal object OnDevicePhoneAgent {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val jsonParser = Json { ignoreUnknownKeys = true; isLenient = true }
    private val jsonMedia = "application/json; charset=utf-8".toMediaType()
    private val httpClient = OkHttpClient.Builder()
        .connectionPool(ConnectionPool(6, 3, TimeUnit.MINUTES))
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(35, TimeUnit.SECONDS)
        .writeTimeout(15, TimeUnit.SECONDS)
        .build()

    private val _state = MutableStateFlow(PhoneAgentRunState())
    val state: StateFlow<PhoneAgentRunState> = _state.asStateFlow()

    @Volatile
    private var currentJob: Job? = null

    @Volatile
    private var pendingConfirmDeferred: CompletableDeferred<Boolean>? = null

    private val SENSITIVE_KEYWORDS = listOf(
        "支付", "付款", "转账", "确认支付", "立即付款", "确认下单", "提交订单",
        "发送", "确认发送", "删除", "注销", "卸载", "同意授权", "pay", "transfer", "checkout",
    )

    private val PRELAUNCH_PREFIXES = listOf(
        "帮我打开", "请帮我打开", "请打开", "打开", "帮我在", "请在", "在",
        "帮我用", "请用", "用", "去", "上", "进入", "启动",
    )

    private const val MAX_BATCH_STEPS = 4
    private const val MIN_USABLE_A11Y_TARGETS = 4

    fun isSensitiveAction(reason: String, targetText: String = ""): Boolean {
        val combined = "$reason $targetText".lowercase(Locale.ROOT)
        return SENSITIVE_KEYWORDS.any { combined.contains(it) }
    }

    /**
     * Step-0 zero-LLM app detector for multi-step goals like "打开高德地图搜索附近咖啡" or "在美团点一杯拿铁".
     * Picks the longest unambiguous installed app name or Chinese alias matching right after the verb prefix.
     */
    internal fun extractInitialAppFromGoal(
        goal: String,
        installedApps: List<LauncherAppEntry>,
    ): LauncherAppEntry? {
        val trimmed = goal.trim()
        if (trimmed.isEmpty() || installedApps.isEmpty()) return null
        val prefix = PRELAUNCH_PREFIXES.firstOrNull { trimmed.startsWith(it) } ?: return null
        val rest = trimmed.substring(prefix.length).trim()
        if (rest.length < 2) return null
        val restLower = rest.lowercase(Locale.ROOT)

        var bestApp: LauncherAppEntry? = null
        var bestLen = 0

        for (app in installedApps) {
            if (app.isSelf) continue
            val names = buildList {
                val lbl = app.label.trim()
                if (lbl.length >= 2) add(lbl)
                LauncherAppRepository.CHINESE_APP_ALIASES[app.packageName].orEmpty()
                    .filter { it.length >= 2 }
                    .forEach { add(it) }
            }
            for (name in names) {
                val nLower = name.lowercase(Locale.ROOT)
                if (restLower.startsWith(nLower) && nLower.length > bestLen) {
                    // Guard: ASCII names must end on a non-ASCII/separator boundary so "We" doesn't match "Weather"
                    val isAscii = nLower.all { it.code < 128 }
                    val nextChar = restLower.getOrNull(nLower.length)
                    if (!isAscii || nextChar == null || !nextChar.isLetterOrDigit()) {
                        bestApp = app
                        bestLen = nLower.length
                    }
                }
            }
        }
        return bestApp
    }

    fun startGoal(
        context: Context,
        goal: String,
        installedApps: List<LauncherAppEntry>,
        maxSteps: Int = 12,
    ) {
        val appCtx = context.applicationContext
        val cleanGoal = goal.trim()
        if (cleanGoal.isEmpty()) return

        stop(appCtx, "已切换为新任务")

        val cfg = OnDeviceLlmStore.read(appCtx)
        if (!cfg.configured) {
            _state.update {
                it.copy(
                    running = false,
                    goal = cleanGoal,
                    lastOk = false,
                    lastResult = "请先点击右上角设置配置本机模型 API Key，或连接 Astmora 主机",
                    statusText = "尚未配置本机模型",
                )
            }
            return
        }

        val shellLikelyReady = ControlShellBootstrapper.isShellRunningCached() ||
            ControlShellBootstrapper.isShizukuGranted() ||
            ControlShellBootstrapper.isRootBinaryDetected() ||
            RootSystemBridge.isSuPresent()
        val a11yReady = AstmoraAccessibilityService.connected()
        if (!shellLikelyReady && !a11yReady) {
            _state.update {
                it.copy(
                    running = false,
                    goal = cleanGoal,
                    lastOk = false,
                    lastResult = "操作手机需要先开启 Astmora 无障碍服务，或授予 Root / Shizuku 权限",
                    statusText = "缺少控屏权限",
                )
            }
            return
        }

        _state.value = PhoneAgentRunState(
            running = true,
            goal = cleanGoal,
            stepIndex = 0,
            maxSteps = maxSteps,
            progressPercent = 12,
            phaseIndex = 0,
            statusText = "正在规划执行路径…",
            stepLog = listOf("目标：$cleanGoal"),
        )
        PhoneAgentCapsuleOverlay.showRunning(
            context = appCtx,
            stepTitle = "Astmora 中枢执行中",
            detail = cleanGoal,
            onStop = { stop(appCtx, "你已手动停止") },
        )

        currentJob = scope.launch {
            runLoop(appCtx, cfg, cleanGoal, installedApps, maxSteps)
        }
    }

    fun respondConfirm(allow: Boolean) {
        pendingConfirmDeferred?.complete(allow)
        pendingConfirmDeferred = null
        _state.update { it.copy(pendingConfirmSummary = null) }
    }

    fun bringVirtualToForeground(context: Context) {
        val appCtx = context.applicationContext
        val cur = _state.value
        val pkg = cur.virtualPkg
        val did = cur.displayId
        if (pkg.isEmpty() && did <= Display.DEFAULT_DISPLAY) return
        scope.launch {
            val executor = AndroidControlExecutor(appCtx)
            val args = JSONObject().apply {
                if (pkg.isNotEmpty()) put("pkg", pkg)
                if (did > Display.DEFAULT_DISPLAY) put("displayId", did)
            }
            val resp = executor.execute("virtual.show", args)
            if (resp.optBoolean("ok", false)) {
                _state.update {
                    it.copy(
                        displayId = Display.DEFAULT_DISPLAY,
                        virtualPkg = "",
                        virtualLabel = "",
                        statusText = "已切回主屏显示",
                    )
                }
                appendLog("已将后台虚拟屏应用切到主屏")
            }
        }
    }

    fun stop(context: Context? = null, reason: String = "已停止执行") {
        pendingConfirmDeferred?.complete(false)
        pendingConfirmDeferred = null
        currentJob?.cancel()
        currentJob = null
        val wasRunning = _state.value.running
        _state.update {
            it.copy(
                running = false,
                pendingConfirmSummary = null,
                statusText = if (wasRunning) reason else it.statusText,
                lastResult = if (wasRunning) reason else it.lastResult,
                lastOk = false,
            )
        }
        if (context != null && wasRunning) {
            PhoneAgentCapsuleOverlay.showFinished(context, ok = false, message = reason)
        } else {
            PhoneAgentCapsuleOverlay.dismiss()
        }
    }

    private suspend fun runLoop(
        appCtx: Context,
        cfg: OnDeviceLlmConfig,
        goal: String,
        installedApps: List<LauncherAppEntry>,
        maxSteps: Int,
    ) {
        val executor = AndroidControlExecutor(appCtx)
        val history = ArrayList<String>()
        var activeDisplayId = Display.DEFAULT_DISPLAY
        var activeVirtualPkg = ""
        var activeVirtualLabel = ""
        val runStartMs = SystemClock.elapsedRealtime()

        if (cfg.preferVirtualScreen && !AndroidControlExecutor.isShellAlive() &&
            (ControlShellBootstrapper.isShizukuGranted() || ControlShellBootstrapper.isRootBinaryDetected() || RootSystemBridge.isSuPresent())
        ) {
            ControlShellBootstrapper.ensureStartedBlocking(appCtx, false, 2800L)
        }
        val shellAlive = AndroidControlExecutor.isShellAlive()
        if (!shellAlive && !AstmoraAccessibilityService.connected()) {
            finishRun(appCtx, ok = false, message = "操作手机需要先开启 Astmora 无障碍服务，或授予 Root / Shizuku 权限")
            return
        }
        val canUseVirtual = cfg.preferVirtualScreen && shellAlive

        // Step-0 Fast-Start: skip an entire 3-4s LLM cycle when the target app is explicitly named in the goal
        val prelaunchApp = extractInitialAppFromGoal(goal, installedApps)
        if (prelaunchApp != null) {
            val t0 = SystemClock.elapsedRealtime()
            updateProgress(appCtx, 0, maxSteps, activeDisplayId, "秒开「${prelaunchApp.label}」…")
            if (canUseVirtual) {
                val vResp = executor.execute(
                    "virtual.open",
                    JSONObject().put("package", prelaunchApp.packageName).put("app", prelaunchApp.label),
                )
                val newDid = vResp.optInt("displayId", vResp.optInt("display_id", 0))
                if (vResp.optBoolean("ok", false) && newDid > 0) {
                    activeDisplayId = newDid
                    activeVirtualPkg = vResp.optString("pkg", prelaunchApp.packageName)
                    activeVirtualLabel = vResp.optString("label", prelaunchApp.label)
                    _state.update {
                        it.copy(
                            displayId = activeDisplayId,
                            virtualPkg = activeVirtualPkg,
                            virtualLabel = activeVirtualLabel,
                        )
                    }
                    waitForAppWindowReady(executor, activeDisplayId, activeVirtualPkg, maxWaitMs = 1100L)
                    val ms = SystemClock.elapsedRealtime() - t0
                    history.add("预启动: 后台虚拟屏 #$newDid 已打开 $activeVirtualLabel")
                    appendLog("预启动(${ms}ms)：后台虚拟屏打开「$activeVirtualLabel」")
                }
            }
            if (activeDisplayId == Display.DEFAULT_DISPLAY) {
                val resp = executor.execute(
                    "app.open",
                    JSONObject().put("package", prelaunchApp.packageName).put("label", prelaunchApp.label),
                )
                if (resp.optBoolean("ok", false)) {
                    waitForAppWindowReady(executor, Display.DEFAULT_DISPLAY, prelaunchApp.packageName, maxWaitMs = 1000L)
                    val ms = SystemClock.elapsedRealtime() - t0
                    history.add("预启动: 已打开 ${prelaunchApp.label}")
                    appendLog("预启动(${ms}ms)：打开「${prelaunchApp.label}」")
                }
            }
        }

        val dm = appCtx.resources.displayMetrics
        val fallbackSw = dm.widthPixels.coerceAtLeast(720)
        val fallbackSh = dm.heightPixels.coerceAtLeast(1280)

        try {
            for (step in 1..maxSteps) {
                if (!scope.isActive) return
                updateProgress(appCtx, step, maxSteps, activeDisplayId, "极速识屏…")

                val observed = observeScreenFast(executor, activeDisplayId, cfg.visionEnabled, fallbackSw, fallbackSh)
                if (observed == null) {
                    finishRun(appCtx, ok = false, message = "无法读取当前屏幕，请确认无障碍或虚拟屏正常")
                    return
                }
                val screen = observed.screen
                val fgPkg = screen.optString("foregroundPackage", "")
                val includeApps = fgPkg.isEmpty() || fgPkg == appCtx.packageName
                val screenSummary = formatScreenContextForLlm(
                    screen = screen,
                    installedApps = if (includeApps) installedApps else emptyList(),
                    fallbackSw = fallbackSw,
                    fallbackSh = fallbackSh,
                )
                val imageB64 = if (observed.tierLabel == "图") screen.optString("imageBase64", "") else ""

                updateProgress(appCtx, step, maxSteps, activeDisplayId, "思考第 $step 步…")
                val thinkStart = SystemClock.elapsedRealtime()
                val decisions = requestNextPlan(
                    cfg = cfg,
                    goal = goal,
                    step = step,
                    maxSteps = maxSteps,
                    screenSummary = screenSummary,
                    imageBase64 = imageB64,
                    history = history,
                )
                val thinkMs = SystemClock.elapsedRealtime() - thinkStart

                val actStart = SystemClock.elapsedRealtime()
                val batchDesc = ArrayList<String>()
                var shouldStopLoop = false

                for ((idx, decision) in decisions.withIndex()) {
                    if (!scope.isActive) return
                    val hasNextInBatch = idx < decisions.lastIndex
                    val nextDecision = if (hasNextInBatch) decisions[idx + 1] else null

                    when (decision) {
                        is PhoneAgentDecision.Done -> {
                            val totalSec = String.format(Locale.US, "%.1fs", (SystemClock.elapsedRealtime() - runStartMs) / 1000.0)
                            appendLog("✓ ${decision.reply}（总耗时 $totalSec）")
                            finishRun(appCtx, ok = true, message = decision.reply)
                            shouldStopLoop = true
                        }
                        is PhoneAgentDecision.Fail -> {
                            appendLog("✗ ${decision.reason}")
                            finishRun(appCtx, ok = false, message = decision.reason)
                            shouldStopLoop = true
                        }
                        is PhoneAgentDecision.Confirm -> {
                            val approved = awaitUserConfirmation(appCtx, decision.summary)
                            if (!approved) {
                                finishRun(appCtx, ok = false, message = "已取消：${decision.summary}")
                                shouldStopLoop = true
                            } else {
                                history.add("步$step: 用户确认「${decision.summary}」")
                                batchDesc.add("已确认")
                            }
                        }
                        is PhoneAgentDecision.OpenApp -> {
                            val matched = LauncherAppRepository.filterApps(installedApps, decision.app).firstOrNull()
                            val pkg = matched?.packageName ?: decision.app
                            val label = matched?.label ?: decision.app
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "打开「$label」…")
                            var openedVirtual = false
                            if (canUseVirtual && activeDisplayId == Display.DEFAULT_DISPLAY) {
                                val vResp = executor.execute(
                                    "virtual.open",
                                    JSONObject().put("package", pkg).put("app", label),
                                )
                                val newDid = vResp.optInt("displayId", vResp.optInt("display_id", 0))
                                if (vResp.optBoolean("ok", false) && newDid > 0) {
                                    activeDisplayId = newDid
                                    activeVirtualPkg = vResp.optString("pkg", pkg)
                                    activeVirtualLabel = vResp.optString("label", label)
                                    _state.update {
                                        it.copy(
                                            displayId = activeDisplayId,
                                            virtualPkg = activeVirtualPkg,
                                            virtualLabel = activeVirtualLabel,
                                        )
                                    }
                                    history.add("步$step: 虚拟屏#${newDid} 打开 $activeVirtualLabel")
                                    batchDesc.add("虚拟屏开「$activeVirtualLabel」")
                                    waitForAppWindowReady(executor, activeDisplayId, activeVirtualPkg, maxWaitMs = 1050L)
                                    openedVirtual = true
                                }
                            }
                            if (!openedVirtual) {
                                val resp = executor.execute(
                                    "app.open",
                                    JSONObject().put("package", pkg).put("label", label),
                                )
                                history.add("步$step: open($label)->${resp.optBoolean("ok")}")
                                batchDesc.add("打开「$label」")
                                waitForAppWindowReady(executor, activeDisplayId, pkg, maxWaitMs = 950L)
                            }
                            break // Re-observe immediately after app transition
                        }
                        is PhoneAgentDecision.Tap -> {
                            var confirmedSensitive = false
                            if (isSensitiveAction(decision.reason)) {
                                val approved = awaitUserConfirmation(appCtx, "即将点击：${decision.reason}")
                                if (!approved) {
                                    finishRun(appCtx, ok = false, message = "已拦截敏感点击：${decision.reason}")
                                    shouldStopLoop = true
                                    break
                                }
                                confirmedSensitive = true
                            }
                            val label = decision.reason.ifBlank { "(${decision.x},${decision.y})" }
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "点击：$label")
                            val resp = executor.execute(
                                "ui.action",
                                JSONObject()
                                    .put("displayId", activeDisplayId)
                                    .put("operation", "tap")
                                    .put("x", decision.x)
                                    .put("y", decision.y)
                                    .put("confirmSensitive", confirmedSensitive),
                            )
                            val ok = resp.optBoolean("ok", false)
                            val changed = resp.optString("effect", "") == "changed"
                            history.add("步$step: tap(${decision.x},${decision.y}) $label->$ok")
                            batchDesc.add("点 $label")
                            if (!ok) break
                            val settleMs = when {
                                nextDecision is PhoneAgentDecision.TypeText -> 180L
                                changed -> 140L
                                else -> 250L
                            }
                            delay(settleMs)
                        }
                        is PhoneAgentDecision.LongPress -> {
                            val label = decision.reason.ifBlank { "(${decision.x},${decision.y})" }
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "长按：$label")
                            val resp = executor.execute(
                                "ui.action",
                                JSONObject()
                                    .put("displayId", activeDisplayId)
                                    .put("operation", "long_press")
                                    .put("x", decision.x)
                                    .put("y", decision.y),
                            )
                            history.add("步$step: long_press(${decision.x},${decision.y})->${resp.optBoolean("ok")}")
                            batchDesc.add("长按 $label")
                            delay(240L)
                        }
                        is PhoneAgentDecision.TypeText -> {
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "输入：${decision.text.take(18)}")
                            val resp = executor.execute(
                                "ui.action",
                                JSONObject()
                                    .put("displayId", activeDisplayId)
                                    .put("operation", if (decision.clear) "settext" else "type")
                                    .put("text", decision.text)
                                    .put("clear", decision.clear)
                                    .put("submit", decision.submit),
                            )
                            val ok = resp.optBoolean("ok", false)
                            history.add("步$step: type(\"${decision.text}\",submit=${decision.submit})->$ok")
                            batchDesc.add("输「${decision.text.take(14)}」")
                            if (!ok) break
                            delay(if (decision.submit) 280L else 90L)
                        }
                        is PhoneAgentDecision.Swipe -> {
                            val sw = screen.optInt("screenWidth", fallbackSw).coerceAtLeast(360)
                            val sh = screen.optInt("screenHeight", fallbackSh).coerceAtLeast(640)
                            val (x1, y1, x2, y2) = when (decision.direction.lowercase(Locale.ROOT)) {
                                "down" -> listOf(sw / 2, (sh * 0.30f).toInt(), sw / 2, (sh * 0.76f).toInt())
                                "left" -> listOf((sw * 0.80f).toInt(), sh / 2, (sw * 0.20f).toInt(), sh / 2)
                                "right" -> listOf((sw * 0.20f).toInt(), sh / 2, (sw * 0.80f).toInt(), sh / 2)
                                else -> listOf(sw / 2, (sh * 0.76f).toInt(), sw / 2, (sh * 0.28f).toInt())
                            }
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "滑动：${decision.reason.ifBlank { decision.direction }}")
                            val resp = executor.execute(
                                "ui.action",
                                JSONObject()
                                    .put("displayId", activeDisplayId)
                                    .put("operation", "swipe")
                                    .put("x1", x1).put("y1", y1).put("x2", x2).put("y2", y2)
                                    .put("durationMs", 200),
                            )
                            history.add("步$step: swipe(${decision.direction})->${resp.optBoolean("ok")}")
                            batchDesc.add("滑 ${decision.direction}")
                            delay(220L)
                        }
                        is PhoneAgentDecision.Key -> {
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "按键：${decision.op}")
                            val resp = executor.execute(
                                "ui.action",
                                JSONObject()
                                    .put("displayId", activeDisplayId)
                                    .put("operation", decision.op),
                            )
                            history.add("步$step: key(${decision.op})->${resp.optBoolean("ok")}")
                            batchDesc.add(decision.op)
                            delay(200L)
                        }
                        is PhoneAgentDecision.SystemToggle -> {
                            val verb = if (decision.enabled) "打开" else "关闭"
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "${verb}${decision.toggle.label}…")
                            val res = RootSystemBridge.executeSystemToggleBlocking(decision.toggle, decision.enabled)
                            history.add("步$step: toggle(${decision.toggle.key}=${decision.enabled})->${res.ok}")
                            batchDesc.add("${verb}${decision.toggle.label}")
                            delay(150L)
                        }
                        is PhoneAgentDecision.ShowVirtual -> {
                            if (activeDisplayId > Display.DEFAULT_DISPLAY || activeVirtualPkg.isNotEmpty()) {
                                updateProgress(appCtx, step, maxSteps, activeDisplayId, "正在切回主屏显示…")
                                val resp = executor.execute(
                                    "virtual.show",
                                    JSONObject().apply {
                                        if (activeVirtualPkg.isNotEmpty()) put("pkg", activeVirtualPkg)
                                        if (activeDisplayId > Display.DEFAULT_DISPLAY) put("displayId", activeDisplayId)
                                    },
                                )
                                if (resp.optBoolean("ok", false)) {
                                    activeDisplayId = Display.DEFAULT_DISPLAY
                                    activeVirtualPkg = ""
                                    activeVirtualLabel = ""
                                    _state.update { it.copy(displayId = Display.DEFAULT_DISPLAY, virtualPkg = "", virtualLabel = "") }
                                }
                                history.add("步$step: show_virtual->${resp.optBoolean("ok")}")
                                batchDesc.add("切回主屏")
                                delay(350L)
                            }
                        }
                        is PhoneAgentDecision.Wait -> {
                            val waitMs = decision.ms.coerceIn(250L, 2500L)
                            updateProgress(appCtx, step, maxSteps, activeDisplayId, "等待页面加载…")
                            delay(waitMs)
                            history.add("步$step: wait(${waitMs}ms)")
                            batchDesc.add("等${waitMs}ms")
                        }
                    }

                    if (shouldStopLoop) return
                }

                if (batchDesc.isNotEmpty()) {
                    val actMs = SystemClock.elapsedRealtime() - actStart
                    appendLog("第${step}步(${observed.tierLabel}${observed.elapsedMs}ms·思${thinkMs}ms·执${actMs}ms)：${batchDesc.joinToString(" → ")}")
                }
            }
            finishRun(appCtx, ok = false, message = "已达到最大步数 ($maxSteps)，任务尚未完全结束")
        } catch (err: Throwable) {
            if (err is kotlinx.coroutines.CancellationException) throw err
            val msg = err.message?.takeIf { it.isNotBlank() } ?: err.javaClass.simpleName
            finishRun(appCtx, ok = false, message = "执行出错：$msg")
        }
    }

    /**
     * Polls Accessibility snapshot every 100ms after launching an app so we proceed the instant
     * the app's UI actually paints (typically 350-550ms) instead of sleeping blindly for 1400ms.
     */
    private suspend fun waitForAppWindowReady(
        executor: AndroidControlExecutor,
        displayId: Int,
        expectedPkg: String,
        maxWaitMs: Long,
    ) {
        val deadline = SystemClock.elapsedRealtime() + maxWaitMs
        delay(220L)
        while (SystemClock.elapsedRealtime() < deadline && scope.isActive) {
            if (AstmoraAccessibilityService.connected()) {
                val snap = executor.execute("ui.snapshot", JSONObject().put("displayId", displayId).put("limit", 40))
                if (snap.optBoolean("ok", false)) {
                    val fg = snap.optString("foregroundPackage", "")
                    val count = countLabeledTargets(snap)
                    if ((expectedPkg.isEmpty() || fg == expectedPkg) && count >= 3) {
                        delay(120L)
                        return
                    }
                }
            }
            delay(100L)
        }
    }

    /**
     * Automatic Turbo-First 3-Tier Observe (zero manual toggle needed!):
     * 1. ALWAYS try `ui.snapshot` (~15-25ms, zero screenshot, zero OCR, zero image upload) FIRST when
     *    Accessibility is connected; if >= 4 labeled controls exist (~90% of screens), return immediately!
     * 2. Only on sparse/blind screens (WebView/Flutter/game/canvas):
     *    - If `visionEnabled` -> lightweight 640px `ui.capture` JPEG (skips redundant ML Kit OCR).
     *    - Otherwise -> local ML Kit OCR (`ui.screen`, omitImage=true).
     */
    private fun observeScreenFast(
        executor: AndroidControlExecutor,
        displayId: Int,
        visionEnabled: Boolean,
        fallbackSw: Int,
        fallbackSh: Int,
    ): FastObserveResult? {
        val t0 = SystemClock.elapsedRealtime()

        if (AstmoraAccessibilityService.connected()) {
            val snap = executor.execute("ui.snapshot", JSONObject().put("displayId", displayId).put("limit", 90))
            if (snap.optBoolean("ok", false) && countLabeledTargets(snap) >= MIN_USABLE_A11Y_TARGETS) {
                if (!snap.has("screenWidth")) snap.put("screenWidth", fallbackSw)
                if (!snap.has("screenHeight")) snap.put("screenHeight", fallbackSh)
                return FastObserveResult(snap, "树", SystemClock.elapsedRealtime() - t0)
            }
        }

        if (visionEnabled) {
            val cap = executor.execute(
                "ui.capture",
                JSONObject()
                    .put("displayId", displayId)
                    .put("maxLongEdge", 640)
                    .put("quality", 48)
                    .put("omitImage", false),
            )
            if (cap.optBoolean("ok", false)) {
                return FastObserveResult(cap, "图", SystemClock.elapsedRealtime() - t0)
            }
        }

        val full = executor.execute(
            "ui.screen",
            JSONObject()
                .put("displayId", displayId)
                .put("omitImage", !visionEnabled)
                .put("maxLongEdge", 768)
                .put("quality", 52)
                .put("lineLimit", 45),
        )
        if (full.optBoolean("ok", false)) {
            return FastObserveResult(full, if (visionEnabled) "图" else "OCR", SystemClock.elapsedRealtime() - t0)
        }
        return null
    }

    private fun countLabeledTargets(screen: JSONObject): Int {
        val arr = screen.optJSONArray("targets") ?: return 0
        var count = 0
        for (i in 0 until arr.length()) {
            val t = arr.optJSONObject(i) ?: continue
            val text = t.optString("text", "")
                .ifBlank { t.optString("contentDesc", "") }
                .ifBlank { t.optString("label", "") }
                .trim()
            if (text.isNotEmpty()) count++
        }
        return count
    }

    private suspend fun awaitUserConfirmation(appCtx: Context, summary: String): Boolean {
        val deferred = CompletableDeferred<Boolean>()
        pendingConfirmDeferred = deferred
        _state.update {
            it.copy(
                pendingConfirmSummary = summary,
                statusText = "等待确认：$summary",
            )
        }
        PhoneAgentCapsuleOverlay.showConfirm(appCtx, summary) { decision ->
            respondConfirm(decision)
        }
        val allowed = runCatching { deferred.await() }.getOrDefault(false)
        pendingConfirmDeferred = null
        _state.update { it.copy(pendingConfirmSummary = null) }
        return allowed
    }

    private fun updateProgress(
        appCtx: Context,
        step: Int,
        maxSteps: Int,
        displayId: Int,
        detail: String,
    ) {
        val stepTag = if (step == 0) "极速启动" else "第 $step/$maxSteps 步"
        val prefix = if (displayId > Display.DEFAULT_DISPLAY) "后台虚拟屏 · $stepTag" else "智能中枢 · $stepTag"
        val pct = computeProgressPercent(step, maxSteps, detail)
        val phase = computePhaseIndex(step, detail)
        _state.update {
            it.copy(
                stepIndex = step,
                progressPercent = pct,
                phaseIndex = phase,
                displayId = displayId,
                statusText = detail,
            )
        }
        val hasVirtual = displayId > Display.DEFAULT_DISPLAY || _state.value.virtualPkg.isNotEmpty()
        PhoneAgentCapsuleOverlay.showRunning(
            context = appCtx,
            stepTitle = "$prefix · $pct%",
            detail = detail,
            onBringToFront = if (hasVirtual) ({ bringVirtualToForeground(appCtx) }) else null,
            onStop = { stop(appCtx, "你已手动停止") },
        )
    }

    internal fun computeProgressPercent(step: Int, maxSteps: Int, detail: String): Int {
        if (step <= 0) return 22
        val safeMax = maxSteps.coerceAtLeast(1)
        val base = 24 + ((step.toFloat() / safeMax.toFloat()) * 68f).toInt()
        val bump = if (detail.contains("思考")) 3 else if (detail.contains("完成") || detail.contains("校验")) 6 else 0
        return (base + bump).coerceIn(18, 94)
    }

    internal fun computePhaseIndex(step: Int, detail: String): Int = when {
        step <= 0 && detail.contains("秒开") -> 1
        step <= 0 -> 0
        step == 1 && detail.contains("识屏") -> 1
        detail.contains("校验") || detail.contains("完成") -> 3
        else -> 2
    }

    private fun appendLog(line: String) {
        _state.update { st ->
            st.copy(stepLog = (st.stepLog + line).takeLast(24))
        }
    }

    private fun finishRun(appCtx: Context, ok: Boolean, message: String) {
        currentJob = null
        val cur = _state.value
        val hasVirtual = cur.displayId > Display.DEFAULT_DISPLAY || cur.virtualPkg.isNotEmpty()
        _state.update {
            it.copy(
                running = false,
                progressPercent = if (ok) 100 else it.progressPercent,
                phaseIndex = if (ok) 4 else it.phaseIndex,
                pendingConfirmSummary = null,
                statusText = message,
                lastResult = message,
                lastOk = ok,
            )
        }
        PhoneAgentCapsuleOverlay.showFinished(
            context = appCtx,
            ok = ok,
            message = message,
            onBringToFront = if (hasVirtual) ({ bringVirtualToForeground(appCtx) }) else null,
        )
    }

    private fun extractCenterXY(obj: JsonObject): Pair<Int, Int>? {
        (obj["center"] as? JsonObject)?.let { c ->
            val x = c["x"]?.jsonPrimitive?.intOrNull ?: -1
            val y = c["y"]?.jsonPrimitive?.intOrNull ?: -1
            if (x >= 0 && y >= 0) return x to y
        }
        val flatX = obj["cx"]?.jsonPrimitive?.intOrNull
            ?: obj["centerX"]?.jsonPrimitive?.intOrNull
            ?: obj["x"]?.jsonPrimitive?.intOrNull
            ?: -1
        val flatY = obj["cy"]?.jsonPrimitive?.intOrNull
            ?: obj["centerY"]?.jsonPrimitive?.intOrNull
            ?: obj["y"]?.jsonPrimitive?.intOrNull
            ?: -1
        if (flatX >= 0 && flatY >= 0) return flatX to flatY
        (obj["bounds"] as? JsonObject)?.let { b ->
            val l = b["left"]?.jsonPrimitive?.intOrNull ?: -1
            val t = b["top"]?.jsonPrimitive?.intOrNull ?: -1
            val r = b["right"]?.jsonPrimitive?.intOrNull ?: -1
            val bot = b["bottom"]?.jsonPrimitive?.intOrNull ?: -1
            if (l >= 0 && t >= 0 && r > l && bot > t) {
                return ((l + r) / 2) to ((t + bot) / 2)
            }
        }
        return null
    }

    internal fun formatScreenContextForLlm(
        screen: JSONObject,
        installedApps: List<LauncherAppEntry>,
        fallbackSw: Int = 1080,
        fallbackSh: Int = 2400,
    ): String = formatScreenContextFromJsonString(screen.toString(), installedApps, fallbackSw, fallbackSh)

    internal fun formatScreenContextFromJsonString(
        screenJson: String,
        installedApps: List<LauncherAppEntry>,
        fallbackSw: Int = 1080,
        fallbackSh: Int = 2400,
    ): String {
        val root = runCatching { jsonParser.parseToJsonElement(screenJson).jsonObject }.getOrNull()
            ?: return "屏幕信息解析失败\n"
        val sw = root["screenWidth"]?.jsonPrimitive?.intOrNull ?: fallbackSw
        val sh = root["screenHeight"]?.jsonPrimitive?.intOrNull ?: fallbackSh
        val fg = root["foregroundPackage"]?.jsonPrimitive?.contentOrNull.orEmpty()
        val sb = StringBuilder(1024)
        sb.append("屏:${sw}x${sh} 包:$fg\n")

        val seenLabels = HashSet<String>()
        val targets = runCatching { root["targets"]?.jsonArray }.getOrNull()
        if (targets != null && targets.isNotEmpty()) {
            sb.append("控件:\n")
            var emitted = 0
            for (i in 0 until targets.size) {
                if (emitted >= 34) break
                val t = targets[i] as? JsonObject ?: continue
                val label = t["text"]?.jsonPrimitive?.contentOrNull.orEmpty()
                    .ifBlank { t["contentDesc"]?.jsonPrimitive?.contentOrNull.orEmpty() }
                    .ifBlank { t["label"]?.jsonPrimitive?.contentOrNull.orEmpty() }
                    .trim()
                    .take(28)
                val (cx, cy) = extractCenterXY(t) ?: continue
                val clickable = t["clickable"]?.jsonPrimitive?.booleanOrNull == true
                val editable = t["editable"]?.jsonPrimitive?.booleanOrNull == true
                if (label.isEmpty() && !editable) continue
                if (label.isNotEmpty()) seenLabels.add(label.lowercase(Locale.ROOT))
                val flag = when {
                    clickable && editable -> "[点,输]"
                    editable -> "[输]"
                    clickable -> "[点]"
                    else -> ""
                }
                sb.append("$label@$cx,$cy$flag\n")
                emitted++
            }
        }

        val lines = runCatching { root["lines"]?.jsonArray }.getOrNull()
        if (lines != null && lines.isNotEmpty()) {
            val ocrOut = StringBuilder()
            var emitted = 0
            for (i in 0 until lines.size) {
                if (emitted >= 22) break
                val l = lines[i] as? JsonObject ?: continue
                val text = l["text"]?.jsonPrimitive?.contentOrNull.orEmpty().trim().take(28)
                if (text.isEmpty() || text.lowercase(Locale.ROOT) in seenLabels) continue
                val center = extractCenterXY(l)
                ocrOut.append(text)
                if (center != null) ocrOut.append("@${center.first},${center.second}")
                ocrOut.append('\n')
                emitted++
            }
            if (ocrOut.isNotEmpty()) {
                sb.append("文字:\n").append(ocrOut)
            }
        }

        if (installedApps.isNotEmpty()) {
            val topApps = installedApps.take(20).joinToString("、") { it.label }
            sb.append("应用:$topApps\n")
        }
        return sb.toString()
    }

    private fun requestNextPlan(
        cfg: OnDeviceLlmConfig,
        goal: String,
        step: Int,
        maxSteps: Int,
        screenSummary: String,
        imageBase64: String,
        history: List<String>,
    ): List<PhoneAgentDecision> {
        val systemPrompt = """
你是高速 Android 智能中枢控屏引擎「Astmora」。根据屏幕控件(名称@x,y)只返回紧凑 JSON，不要解释。
单步格式：{"action":...}；确定连续动作时强烈推荐一次返回多步：{"steps":[动作1,动作2]}（最多4步，如先tap搜索框再type+submit）。
动作：
open_app(app,reason) | tap(x,y,reason) | long_press(x,y,reason) | type(text,clear,submit,reason) | swipe(direction:up/down/left/right,reason) | back/enter/home(reason) | system_toggle(key:wifi/mobile_data/bluetooth/airplane/dnd/dark_mode/battery_saver/auto_rotate,enabled,reason) | show_virtual(reason) | wait(ms,reason) | confirm(summary) | done(reply) | fail(reason)。
支付/转账/下单/发送/删除前必发 confirm。达成目标立刻 done。
        """.trimIndent()

        val userText = buildString {
            append("目标:$goal (第$step/${maxSteps}步)\n")
            if (history.isNotEmpty()) {
                append("历史:")
                append(history.takeLast(5).joinToString(" | "))
                append('\n')
            }
            append(screenSummary)
        }

        val messages = JSONArray()
            .put(JSONObject().put("role", "system").put("content", systemPrompt))

        if (imageBase64.isNotBlank()) {
            val contentParts = JSONArray()
                .put(JSONObject().put("type", "text").put("text", userText))
                .put(
                    JSONObject()
                        .put("type", "image_url")
                        .put("image_url", JSONObject().put("url", "data:image/jpeg;base64,$imageBase64")),
                )
            messages.put(JSONObject().put("role", "user").put("content", contentParts))
        } else {
            messages.put(JSONObject().put("role", "user").put("content", userText))
        }

        val body = JSONObject()
            .put("model", cfg.model)
            .put("temperature", 0.05)
            .put("max_tokens", 220)
            .put("messages", messages)

        val endpoint = buildChatCompletionsUrl(cfg.baseUrl)
        val req = Request.Builder()
            .url(endpoint)
            .header("Authorization", "Bearer ${cfg.apiKey}")
            .header("Content-Type", "application/json")
            .post(body.toString().toRequestBody(jsonMedia))
            .build()

        httpClient.newCall(req).execute().use { resp ->
            val raw = resp.body?.string().orEmpty()
            if (!resp.isSuccessful) {
                return listOf(PhoneAgentDecision.Fail("模型请求失败 HTTP ${resp.code}"))
            }
            val root = runCatching { JSONObject(raw) }.getOrNull()
                ?: return listOf(PhoneAgentDecision.Fail("模型返回格式异常"))
            val content = root.optJSONArray("choices")
                ?.optJSONObject(0)
                ?.optJSONObject("message")
                ?.optString("content", "")
                .orEmpty()
            return parseAgentPlan(content)
        }
    }

    internal fun buildChatCompletionsUrl(rawBase: String): String {
        val clean = rawBase.trim().trimEnd('/')
        return if (clean.endsWith("/chat/completions", ignoreCase = true)) {
            clean
        } else {
            "$clean/chat/completions"
        }
    }

    internal fun parseAgentDecision(rawContent: String): PhoneAgentDecision =
        parseAgentPlan(rawContent).firstOrNull() ?: PhoneAgentDecision.Fail("模型未返回有效操作指令")

    internal fun parseAgentPlan(rawContent: String): List<PhoneAgentDecision> {
        val stripped = rawContent.trim()
            .removePrefix("```json")
            .removePrefix("```")
            .removeSuffix("```")
            .trim()
        val start = stripped.indexOf('{')
        val end = stripped.lastIndexOf('}')
        if (start < 0 || end <= start) {
            return if (stripped.isNotBlank()) {
                listOf(PhoneAgentDecision.Done(stripped.take(240)))
            } else {
                listOf(PhoneAgentDecision.Fail("模型未返回有效操作指令"))
            }
        }
        val obj = runCatching {
            jsonParser.parseToJsonElement(stripped.substring(start, end + 1)).jsonObject
        }.getOrNull() ?: return listOf(PhoneAgentDecision.Fail("解析模型 JSON 失败"))

        val stepsArr = runCatching { obj["steps"]?.jsonArray }.getOrNull()
        if (stepsArr != null && stepsArr.isNotEmpty()) {
            val parsed = stepsArr.take(MAX_BATCH_STEPS)
                .mapNotNull { it as? JsonObject }
                .map { parseSingleActionObject(it) }
            if (parsed.isNotEmpty()) return parsed
        }
        return listOf(parseSingleActionObject(obj))
    }

    private fun parseSingleActionObject(obj: JsonObject): PhoneAgentDecision {
        val action = obj["action"]?.jsonPrimitive?.contentOrNull.orEmpty().trim().lowercase(Locale.ROOT)
        val reason = obj["reason"]?.jsonPrimitive?.contentOrNull.orEmpty().trim()
        return when (action) {
            "open_app", "open" -> PhoneAgentDecision.OpenApp(
                app = (obj["app"]?.jsonPrimitive?.contentOrNull
                    ?: obj["package"]?.jsonPrimitive?.contentOrNull
                    ?: "").trim(),
                reason = reason,
            )
            "tap", "click" -> PhoneAgentDecision.Tap(
                x = obj["x"]?.jsonPrimitive?.intOrNull ?: 0,
                y = obj["y"]?.jsonPrimitive?.intOrNull ?: 0,
                reason = reason,
            )
            "long_press", "longtap" -> PhoneAgentDecision.LongPress(
                x = obj["x"]?.jsonPrimitive?.intOrNull ?: 0,
                y = obj["y"]?.jsonPrimitive?.intOrNull ?: 0,
                reason = reason,
            )
            "type", "input", "settext" -> PhoneAgentDecision.TypeText(
                text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                clear = obj["clear"]?.jsonPrimitive?.booleanOrNull ?: false,
                submit = obj["submit"]?.jsonPrimitive?.booleanOrNull ?: false,
                reason = reason,
            )
            "swipe", "scroll" -> PhoneAgentDecision.Swipe(
                direction = (obj["direction"]?.jsonPrimitive?.contentOrNull ?: "up").trim(),
                reason = reason,
            )
            "back", "home", "enter", "recents" -> PhoneAgentDecision.Key(op = action, reason = reason)
            "system_toggle", "toggle" -> {
                val rawKey = obj["key"]?.jsonPrimitive?.contentOrNull.orEmpty()
                val toggle = RootSystemToggle.fromKey(rawKey)
                if (toggle != null) {
                    PhoneAgentDecision.SystemToggle(
                        toggle = toggle,
                        enabled = obj["enabled"]?.jsonPrimitive?.booleanOrNull ?: true,
                        reason = reason,
                    )
                } else {
                    PhoneAgentDecision.Fail("未知系统开关：$rawKey")
                }
            }
            "show_virtual", "bring_to_front" -> PhoneAgentDecision.ShowVirtual(reason = reason)
            "wait" -> PhoneAgentDecision.Wait(
                ms = obj["ms"]?.jsonPrimitive?.longOrNull ?: 800L,
                reason = reason,
            )
            "confirm" -> PhoneAgentDecision.Confirm(
                summary = (obj["summary"]?.jsonPrimitive?.contentOrNull ?: "").trim()
                    .ifBlank { reason.ifBlank { "确认执行下一步操作" } },
            )
            "done", "finish" -> PhoneAgentDecision.Done(
                reply = (obj["reply"]?.jsonPrimitive?.contentOrNull
                    ?: obj["summary"]?.jsonPrimitive?.contentOrNull
                    ?: "").trim().ifBlank { reason.ifBlank { "已完成任务" } },
            )
            "fail", "error" -> PhoneAgentDecision.Fail(reason = reason.ifBlank { "无法完成该任务" })
            else -> PhoneAgentDecision.Fail("未知操作：$action")
        }
    }
}
