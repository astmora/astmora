package ai.astmora.workbench.launcher

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.SystemClock
import android.provider.Settings
import androidx.core.content.ContextCompat
import ai.astmora.control.AndroidControlExecutor
import ai.astmora.control.ControlShellBootstrapper
import ai.astmora.workbench.AstmoraAccessibilityService
import ai.astmora.workbench.BuildConfig
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.nio.charset.StandardCharsets
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

internal data class RootExecResult(
    val ok: Boolean,
    val exitCode: Int,
    val stdout: String = "",
    val error: String = "",
)

internal data class RootProvisionReport(
    val ok: Boolean,
    val rootGranted: Boolean,
    val accessibilityEnabled: Boolean = false,
    val overlayGranted: Boolean = false,
    val writeSettingsGranted: Boolean = false,
    val runtimePermissionsGranted: Boolean = false,
    val batteryWhitelisted: Boolean = false,
    val shellEngineReady: Boolean = false,
    val defaultHomePinned: Boolean = false,
    val summary: String = "",
)

internal enum class RootSystemToggle(
    val key: String,
    val label: String,
    val onCmd: String,
    val offCmd: String,
) {
    Wifi(
        key = "wifi",
        label = "Wi-Fi",
        onCmd = "svc wifi enable",
        offCmd = "svc wifi disable",
    ),
    MobileData(
        key = "mobile_data",
        label = "移动数据",
        onCmd = "svc data enable",
        offCmd = "svc data disable",
    ),
    Bluetooth(
        key = "bluetooth",
        label = "蓝牙",
        onCmd = "svc bluetooth enable",
        offCmd = "svc bluetooth disable",
    ),
    Airplane(
        key = "airplane",
        label = "飞行模式",
        onCmd = "cmd connectivity airplane-mode enable",
        offCmd = "cmd connectivity airplane-mode disable",
    ),
    Dnd(
        key = "dnd",
        label = "勿扰模式",
        onCmd = "cmd notification set_dnd priority",
        offCmd = "cmd notification set_dnd off",
    ),
    DarkMode(
        key = "dark_mode",
        label = "深色模式",
        onCmd = "cmd uimode night yes",
        offCmd = "cmd uimode night no",
    ),
    BatterySaver(
        key = "battery_saver",
        label = "省电模式",
        onCmd = "settings put global low_power 1",
        offCmd = "settings put global low_power 0",
    ),
    AutoRotate(
        key = "auto_rotate",
        label = "自动旋转",
        onCmd = "settings put system accelerometer_rotation 1",
        offCmd = "settings put system accelerometer_rotation 0",
    ),
    ;

    companion object {
        fun fromKey(raw: String): RootSystemToggle? {
            val k = raw.trim().lowercase()
            return entries.firstOrNull { it.key == k } ?: when (k) {
                "data", "5g", "cellular" -> MobileData
                "bt" -> Bluetooth
                "flight", "airplane_mode" -> Airplane
                "do_not_disturb", "zen" -> Dnd
                "night", "dark" -> DarkMode
                "low_power", "power_save" -> BatterySaver
                "rotation", "rotate" -> AutoRotate
                else -> null
            }
        }
    }
}

/**
 * Root-powered system control and one-tap privilege bootstrapper for Astmora AI Desktop.
 * Supports Magisk, KernelSU, SukiSU, APatch, and temporary root environments.
 */
internal object RootSystemBridge {
    private val SU_CANDIDATES = listOf(
        "/debug_ramdisk/su",
        "/data/adb/ksu/bin/su",
        "/data/adb/ap/bin/su",
        "/data/adb/magisk/su",
        "/system/bin/su",
        "/system/xbin/su",
        "/sbin/su",
        "/vendor/bin/su",
        "/su/bin/su",
    )

    private val SAFE_PACKAGE_REGEX = Regex("""^[a-zA-Z0-9._]+$""")
    val ACCESSIBILITY_COMPONENT: String =
        "${BuildConfig.APPLICATION_ID}/ai.astmora.workbench.AstmoraAccessibilityService"

    /**
     * Exact single-Activity components of OEM stock Home screens (NEVER the whole package!),
     * so RecentsActivity & TouchInteractionService (gesture nav) stay 100% intact when disabled
     * for zero-flash home resolution on ColorOS/HyperOS/OriginOS, and cleanly restored on exit.
     */
    internal val STOCK_HOME_ACTIVITY_COMPONENTS = listOf(
        "com.android.launcher/.Launcher",
        "com.oppo.launcher/.Launcher",
        "com.miui.home/.launcher.Launcher",
        "com.bbk.launcher2/.Launcher",
    )

    private val autoScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val autoProvisionInFlight = AtomicBoolean(false)
    @Volatile
    private var lastAutoProvisionAttemptMs = 0L
    @Volatile
    private var lastAutoRootDeniedMs = 0L
    private const val AUTO_RETRY_COOLDOWN_MS = 45_000L
    private const val AUTO_DENIED_COOLDOWN_MS = 300_000L

    /**
     * Zero-touch Root self-healing called automatically on launcher/app startup & resume.
     * Returns immediately in < 2ms when all capabilities are already healthy; otherwise silently
     * enables/rebinds Accessibility, grants Overlay/WriteSettings/Mic/Camera/Notifications/Doze,
     * and starts the UID 2000 virtual display engine in the background without user interaction.
     */
    fun ensureAutoProvisionedAsync(context: Context, force: Boolean = false) {
        val appCtx = context.applicationContext
        if (!needsAnyPrivilegeHeal(appCtx)) return
        val now = SystemClock.elapsedRealtime()
        if (!force) {
            if (lastAutoRootDeniedMs > 0L && (now - lastAutoRootDeniedMs) < AUTO_DENIED_COOLDOWN_MS) return
            if (lastAutoProvisionAttemptMs > 0L && (now - lastAutoProvisionAttemptMs) < AUTO_RETRY_COOLDOWN_MS) return
        }
        if (!autoProvisionInFlight.compareAndSet(false, true)) return
        lastAutoProvisionAttemptMs = now
        autoScope.launch {
            try {
                // If user has ALREADY chosen Astmora as ROLE_HOME yet OEM ROM reverted MAIN+HOME
                // resolution back to the stock launcher (e.g. after reboot or APK upgrade),
                // automatically re-pin via DONT_KILL_APP so bottom-edge swipe stays 0-flash.
                val shouldRePinHome = AstmoraLauncherController.isHomeAliasEnabled(appCtx) &&
                    AstmoraLauncherController.isRoleHomeHeld(appCtx) &&
                    AstmoraLauncherController.currentDefaultHomePackage(appCtx) != appCtx.packageName
                val report = provisionFullAiDesktop(appCtx, pinDefaultHome = shouldRePinHome)
                if (!report.rootGranted) {
                    lastAutoRootDeniedMs = SystemClock.elapsedRealtime()
                }
            } catch (_: Throwable) {
            } finally {
                autoProvisionInFlight.set(false)
            }
        }
    }

    fun needsAnyPrivilegeHeal(context: Context): Boolean {
        val appCtx = context.applicationContext
        val a11yOk = AstmoraAccessibilityService.connected()
        val overlayOk = PhoneAgentCapsuleOverlay.canDraw(appCtx)
        val writeOk = runCatching { Settings.System.canWrite(appCtx) }.getOrDefault(false)
        val micOk = ContextCompat.checkSelfPermission(appCtx, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
        val camOk = ContextCompat.checkSelfPermission(appCtx, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
        val shellOk = ControlShellBootstrapper.isShellRunningCached()
        val homeDrift = AstmoraLauncherController.isHomeAliasEnabled(appCtx) &&
            AstmoraLauncherController.isRoleHomeHeld(appCtx) &&
            AstmoraLauncherController.currentDefaultHomePackage(appCtx) != appCtx.packageName
        return !(a11yOk && overlayOk && writeOk && micOk && camOk && shellOk) || homeDrift
    }

    fun findSuBinary(): String? {
        for (path in SU_CANDIDATES) {
            val f = File(path)
            if (runCatching { f.exists() && f.canExecute() }.getOrDefault(false)) {
                return path
            }
        }
        val envPath = runCatching { System.getenv("PATH") }.getOrNull().orEmpty()
        for (dir in envPath.split(':')) {
            val clean = dir.trim()
            if (clean.isEmpty()) continue
            val f = File(clean, "su")
            if (runCatching { f.exists() && f.canExecute() }.getOrDefault(false)) {
                return f.absolutePath
            }
        }
        return null
    }

    fun isSuPresent(): Boolean = findSuBinary() != null || ControlShellBootstrapper.isRootBinaryDetected()

    fun execRootBlocking(script: String, timeoutSeconds: Long = 6L): RootExecResult {
        val suBin = findSuBinary() ?: "su"
        var proc: Process? = null
        return try {
            val pb = ProcessBuilder(suBin)
            pb.redirectErrorStream(true)
            proc = pb.start()
            proc.outputStream.use { os ->
                val full = "if [ \"\$(id -u)\" != \"0\" ]; then exit 13; fi\n$script\nexit \$?\n"
                os.write(full.toByteArray(StandardCharsets.UTF_8))
                os.flush()
            }
            val finished = proc.waitFor(timeoutSeconds, TimeUnit.SECONDS)
            if (!finished) {
                proc.destroyForcibly()
                return RootExecResult(ok = false, exitCode = -1, error = "su 执行超时（请在 Root 管理器弹窗中允许授权）")
            }
            val out = runCatching { proc.inputStream.bufferedReader().readText().trim() }.getOrDefault("")
            val code = proc.exitValue()
            if (code == 0) {
                RootExecResult(ok = true, exitCode = 0, stdout = out)
            } else {
                RootExecResult(
                    ok = false,
                    exitCode = code,
                    stdout = out,
                    error = if (code == 13) "未获得 Root 授权" else out.ifBlank { "Root 命令退出码 $code" },
                )
            }
        } catch (t: Throwable) {
            val raw = t.message.orEmpty()
            val friendly = when {
                raw.contains("error=13", ignoreCase = true) || raw.contains("Permission denied", ignoreCase = true) ->
                    "请在 Root 管理器中授权 Astmora"
                raw.contains("error=2", ignoreCase = true) || raw.contains("No such file", ignoreCase = true) ->
                    "当前设备未检测到 Root 环境"
                else -> raw.ifBlank { t.javaClass.simpleName }
            }
            RootExecResult(ok = false, exitCode = -1, error = friendly)
        } finally {
            proc?.destroy()
        }
    }

    suspend fun probeRootGranted(): Boolean = withContext(Dispatchers.IO) {
        val res = execRootBlocking("id -u", timeoutSeconds = 4L)
        res.ok && res.stdout.lines().lastOrNull()?.trim() == "0"
    }

    internal fun mergeEnabledAccessibilityServices(
        existingRaw: String?,
        component: String = ACCESSIBILITY_COMPONENT,
    ): String {
        val cleaned = existingRaw.orEmpty().trim()
        val items = if (cleaned.isEmpty() || cleaned.equals("null", ignoreCase = true)) {
            mutableListOf()
        } else {
            cleaned.split(':')
                .map { it.trim() }
                .filter { it.isNotEmpty() && !it.equals("null", ignoreCase = true) }
                .toMutableList()
        }
        if (items.none { it.equals(component, ignoreCase = true) }) {
            items.add(component)
        }
        return items.joinToString(":")
    }

    internal fun removeAccessibilityService(
        existingRaw: String?,
        component: String = ACCESSIBILITY_COMPONENT,
    ): String {
        val cleaned = existingRaw.orEmpty().trim()
        if (cleaned.isEmpty() || cleaned.equals("null", ignoreCase = true)) return ""
        return cleaned.split(':')
            .map { it.trim() }
            .filter { it.isNotEmpty() && !it.equals("null", ignoreCase = true) && !it.equals(component, ignoreCase = true) }
            .joinToString(":")
    }

    internal fun buildSystemToggleCommand(toggle: RootSystemToggle, enabled: Boolean): String =
        if (enabled) toggle.onCmd else toggle.offCmd

    internal fun buildForceStopCommand(
        packageName: String,
        selfPackage: String = BuildConfig.APPLICATION_ID,
    ): String? {
        val clean = packageName.trim()
        if (clean.isEmpty() || clean == selfPackage || !SAFE_PACKAGE_REGEX.matches(clean)) {
            return null
        }
        return "am force-stop $clean"
    }

    internal fun buildStockHomeToggleScript(
        enableStock: Boolean,
        apkPath: String = "",
    ): String {
        val verb = if (enableStock) "enable" else "disable"
        val cleanApk = apkPath.trim()
        val quotedApk = cleanApk.replace("'", "'\"'\"'")
        return buildString {
            for (comp in STOCK_HOME_ACTIVITY_COMPONENTS) {
                val pkg = comp.substringBefore('/')
                val rawCls = comp.substringAfter('/')
                val fullCls = if (rawCls.startsWith(".")) "$pkg$rawCls" else rawCls
                append("if pm path ").append(pkg).append(" >/dev/null 2>&1; then ")
                if (!enableStock && cleanApk.isNotEmpty()) {
                    // Use DONT_KILL_APP via RootComponentToggleMain so ColorOS TouchInteractionService
                    // is NOT killed and LauncherApplication.onCreate() never restarts to re-enable .Launcher!
                    append("CLASSPATH='").append(quotedApk)
                        .append("' /system/bin/app_process64 /system/bin ai.astmora.control.RootComponentToggleMain disable ")
                        .append(pkg).append(' ').append(fullCls).append(" 0 >/dev/null 2>&1 || ")
                }
                append("pm ").append(verb).append(' ').append(comp).append(" >/dev/null 2>&1 || true; ")
                append("fi\n")
            }
        }
    }

    internal fun buildProvisionScript(
        packageName: String,
        homeActivityClass: String,
        accessibilityComponent: String,
        mergedAccessibilityServices: String,
        pinDefaultHome: Boolean,
        rebindAccessibilityWithoutSelf: String? = null,
        apkPath: String = "",
    ): String {
        val pkg = packageName.trim()
        val a11yMerged = mergedAccessibilityServices.replace("'", "'\"'\"'")
        val sb = StringBuilder()
        // 1. Accessibility Service (non-destructive append; if stuck/disconnected after APK update, toggle to force OS rebind)
        if (rebindAccessibilityWithoutSelf != null) {
            val withoutEscaped = rebindAccessibilityWithoutSelf.replace("'", "'\"'\"'")
            sb.append("settings put secure enabled_accessibility_services '").append(withoutEscaped).append("'\n")
            sb.append("sleep 0.25\n")
        }
        sb.append("settings put secure enabled_accessibility_services '").append(a11yMerged).append("'\n")
        sb.append("settings put secure accessibility_enabled 1\n")
        // 2. Overlay + Write Settings + Background Keep-Alive
        sb.append("appops set ").append(pkg).append(" SYSTEM_ALERT_WINDOW allow >/dev/null 2>&1 || true\n")
        sb.append("appops set ").append(pkg).append(" WRITE_SETTINGS allow >/dev/null 2>&1 || true\n")
        sb.append("appops set ").append(pkg).append(" RUN_ANY_IN_BACKGROUND allow >/dev/null 2>&1 || true\n")
        sb.append("cmd deviceidle whitelist +").append(pkg).append(" >/dev/null 2>&1 || true\n")
        // 3. Runtime permissions for Voice, Torch, Notifications
        sb.append("pm grant ").append(pkg).append(" android.permission.RECORD_AUDIO >/dev/null 2>&1 || true\n")
        sb.append("pm grant ").append(pkg).append(" android.permission.CAMERA >/dev/null 2>&1 || true\n")
        sb.append("pm grant ").append(pkg).append(" android.permission.POST_NOTIFICATIONS >/dev/null 2>&1 || true\n")
        // 4. Optional Default Home Pin (bypasses OEM launcher hiding/bounce-back while keeping Recents & Gestures intact)
        if (pinDefaultHome) {
            sb.append("pm enable ").append(pkg).append('/').append(homeActivityClass).append(" >/dev/null 2>&1 || true\n")
            sb.append("cmd role add-role-holder --user 0 android.app.role.HOME ").append(pkg).append(" >/dev/null 2>&1 || true\n")
            sb.append("cmd package set-home-activity --user 0 ").append(pkg).append('/').append(homeActivityClass).append(" >/dev/null 2>&1 || true\n")
            sb.append(buildStockHomeToggleScript(enableStock = false, apkPath = apkPath))
        }
        sb.append("echo '__ASTMORA_PROVISION_OK__'\n")
        return sb.toString()
    }

    suspend fun provisionFullAiDesktop(
        context: Context,
        pinDefaultHome: Boolean = false,
    ): RootProvisionReport = withContext(Dispatchers.IO) {
        val appCtx = context.applicationContext
        val pkg = appCtx.packageName
        if (!SAFE_PACKAGE_REGEX.matches(pkg)) {
            return@withContext RootProvisionReport(
                ok = false,
                rootGranted = false,
                summary = "包名校验失败",
            )
        }
        val readA11y = execRootBlocking(
            "settings get secure enabled_accessibility_services 2>/dev/null || true",
            timeoutSeconds = 5L,
        )
        if (!readA11y.ok) {
            return@withContext RootProvisionReport(
                ok = false,
                rootGranted = false,
                summary = readA11y.error.ifBlank { "未获得 Root 授权，请在 Magisk/KernelSU 中允许 Astmora" },
            )
        }
        val a11yComponent = "$pkg/ai.astmora.workbench.AstmoraAccessibilityService"
        val merged = mergeEnabledAccessibilityServices(readA11y.stdout, a11yComponent)
        val alreadyListedButDead = !AstmoraAccessibilityService.connected() &&
            readA11y.stdout.contains(a11yComponent, ignoreCase = true)
        val apkPath = runCatching { appCtx.applicationInfo?.sourceDir.orEmpty().trim() }.getOrDefault("")
        val script = buildProvisionScript(
            packageName = pkg,
            homeActivityClass = AstmoraLauncherController.HOME_ACTIVITY_CLASS,
            accessibilityComponent = a11yComponent,
            mergedAccessibilityServices = merged,
            pinDefaultHome = pinDefaultHome,
            rebindAccessibilityWithoutSelf = if (alreadyListedButDead) {
                removeAccessibilityService(readA11y.stdout, a11yComponent)
            } else {
                null
            },
            apkPath = apkPath,
        )
        val apply = execRootBlocking(script, timeoutSeconds = 10L)
        val provisioned = apply.ok && apply.stdout.contains("__ASTMORA_PROVISION_OK__")

        // Immediately boot the UID 2000 virtual display & InputManager engine via Root
        val bootResp = ControlShellBootstrapper.ensureStartedBlocking(appCtx, true, 4500L)
        val shellReady = bootResp.optBoolean("running", false) || AndroidControlExecutor.isShellAlive()

        val parts = buildList {
            if (provisioned) {
                add("无障碍")
                add("悬浮胶囊")
                add("系统亮度/语音/手电筒权限")
                add("防杀后台白名单")
                if (pinDefaultHome) add("默认系统桌面")
            }
            if (shellReady) add("UID 2000 后台虚拟屏引擎")
        }
        RootProvisionReport(
            ok = provisioned || shellReady,
            rootGranted = true,
            accessibilityEnabled = provisioned,
            overlayGranted = provisioned,
            writeSettingsGranted = provisioned,
            runtimePermissionsGranted = provisioned,
            batteryWhitelisted = provisioned,
            shellEngineReady = shellReady,
            defaultHomePinned = provisioned && pinDefaultHome,
            summary = if (parts.isNotEmpty()) {
                "Root 已自动赋能：${parts.joinToString("、")}"
            } else {
                apply.error.ifBlank { "部分授权失败，请重试" }
            },
        )
    }

    fun executeSystemToggleBlocking(toggle: RootSystemToggle, enabled: Boolean): RootExecResult =
        execRootBlocking(buildSystemToggleCommand(toggle, enabled), timeoutSeconds = 5L)

    fun forceStopAppBlocking(packageName: String, selfPackage: String): RootExecResult {
        val cmd = buildForceStopCommand(packageName, selfPackage)
            ?: return RootExecResult(ok = false, exitCode = -1, error = "不允许强停当前应用或无效包名")
        return execRootBlocking(cmd, timeoutSeconds = 5L)
    }

    fun lockScreenBlocking(): RootExecResult =
        execRootBlocking("input keyevent 26", timeoutSeconds = 4L)

    fun restoreStockHomeBlocking(): RootExecResult =
        execRootBlocking(buildStockHomeToggleScript(enableStock = true), timeoutSeconds = 6L)

    suspend fun restoreStockHome(): RootExecResult = withContext(Dispatchers.IO) {
        restoreStockHomeBlocking()
    }
}
