package ai.astmora.control;

import ai.astmora.workbench.ControlMediaProjectionService;
import ai.astmora.workbench.ControlProjectionPermissionActivity;
import ai.astmora.workbench.R;
import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraManager;
import android.media.AudioManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.AlarmClock;
import android.provider.Settings;
import android.util.Base64;
import android.util.Log;
import android.view.Display;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Calendar;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Astmora 原生手机远控执行器（运行在 Astmora APK 进程内，零 JNI 依赖）：
 * - 极速截屏（主屏 API 30+ 无障碍 GPU takeScreenshot，虚拟屏 UID 2000 ImageReader ~15ms）；
 * - 离线中文 ML Kit OCR + 无障碍语义树节点空间对齐（ui.screen / ocr.text / ui.snapshot）；
 * - 原生触控/滑动/按键/文本输入与 1..10 步批量自动化（ui.action / ui.steps）；
 * - 免录屏弹窗 TRUSTED 平行虚拟屏全生命周期管理（virtual.open / list / show / close / resize / mute）；
 * - 系统能力：应用列表/启动、URL 打开、剪贴板、音量、亮度、手电筒、闹钟/计时/提醒、通知推送。
 */
public final class AndroidControlExecutor {
    private static final String TAG = "AstmoraControlExec";
    public static final int SHELL_LOOPBACK_PORT = AstmoraShellHostMain.SHELL_LOOPBACK_PORT;
    private static final String CONTROL_NOTIF_CHANNEL = "astmora_control_notify";
    private static final AtomicInteger NOTIF_SEQ = new AtomicInteger(7200);

    public static final List<String> SUPPORTED_ACTIONS = Arrays.asList(
            "device.info",
            "device.status",
            "shell.boost",
            "screen.projection.request",
            "screen.projection.stop",
            "screen.projection.status",
            "screen.capture",
            "ui.capture",
            "ui.snapshot",
            "ui.tree",
            "ui.screen",
            "ocr.text",
            "ui.action",
            "ui.steps",
            "android.apps",
            "list_apps",
            "virtual.open",
            "virtual.list",
            "virtual.show",
            "virtual.close",
            "virtual.resize",
            "virtual.mute",
            "app.open",
            "url.open",
            "clipboard.get",
            "clipboard.set",
            "volume.set",
            "brightness.set",
            "torch.set",
            "alarm.set",
            "timer.set",
            "reminder.set",
            "notification.post"
    );

    private final Context context;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    /** fb_6fb93aa309a5: openApp/openUrl 前台切换回读轮询上限（ms）。 */
    private static final long FOREGROUND_VERIFY_TIMEOUT_MS = 1200L;

    public AndroidControlExecutor(Context context) {
        this.context = context.getApplicationContext();
    }

    /**
     * 主屏前台切换时异步通知 `AstmoraShellHostMain`：若用户把虚拟屏中正在跑的应用拉回主屏，自动清理旧虚拟屏会话。
     */
    public static void notifyMainForegroundAsync(String pkg) {
        if (pkg == null || pkg.isEmpty()) return;
        if ("ai.astmora".equals(pkg)
                || "ai.astmora.workbench".equals(pkg)
                || "com.android.systemui".equals(pkg)
                || "android".equals(pkg)) {
            return;
        }
        if (!ControlShellBootstrapper.isShellRunningCached()) {
            return;
        }
        Thread t = new Thread(() -> {
            try {
                JSONObject req = new JSONObject();
                req.put("cmd", "virtual.close_if_main_foreground");
                req.put("arguments", new JSONObject().put("pkg", pkg));
                callShellRpc(req, 2500);
            } catch (Throwable ignored) {
            }
        }, "astmora-fg-sync");
        t.setDaemon(true);
        t.start();
    }

    public String executeJson(String reqJson) {
        try {
            JSONObject req = new JSONObject(reqJson);
            String action = req.optString("action", req.optString("cmd", "")).trim();
            JSONObject args = req.optJSONObject("arguments");
            if (args == null) {
                args = req.optJSONObject("params");
            }
            if (args == null) {
                args = req;
            }
            return execute(action, args).toString();
        } catch (Throwable t) {
            return safeErrJson(t);
        }
    }

    public JSONObject execute(String rawAction, JSONObject rawArgs) {
        try {
            String action = rawAction == null ? "" : rawAction.trim();
            if (action.startsWith("control.")) {
                action = action.substring("control.".length()).trim();
            }
            JSONObject args = rawArgs == null ? new JSONObject() : rawArgs;
            JSONObject result = dispatch(action, args);
            if (!result.has("ok")) {
                result.put("ok", true);
            }
            return result;
        } catch (Throwable t) {
            String msg = t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
            JSONObject err = new JSONObject();
            try {
                err.put("ok", false);
                err.put("error", msg);
            } catch (Throwable ignored) {
            }
            return err;
        }
    }

    private JSONObject dispatch(String cmd, JSONObject args) throws Exception {
        switch (cmd) {
            case "device.info":
                return deviceInfo();
            case "device.status":
                return deviceStatus();
            case "shell.boost":
                return ControlShellBootstrapper.ensureStartedBlocking(context, false, 3500L);
            case "screen.projection.request":
                return requestScreenProjection();
            case "screen.projection.stop":
                return stopScreenProjection();
            case "screen.projection.status":
                return screenProjectionStatus();
            case "screen.capture":
                return screenCapture(args, args.optBoolean("withTargets", args.optBoolean("with_targets", false)));
            case "ui.capture":
                return screenCapture(args, true);
            case "ui.snapshot":
            case "ui.tree":
                return uiSnapshot(args);
            case "ui.screen":
            case "ocr.text":
                return uiScreen(args);
            case "ui.action":
            case "input.action":
                return uiAction(args);
            case "ui.steps":
                return uiSteps(args);
            case "android.apps":
            case "list_apps":
                return listApps();
            case "virtual.open":
            case "headless.run": {
                ensureShellForVirtual();
                JSONObject fwd = new JSONObject();
                fwd.put("cmd", "virtual.open");
                fwd.put("arguments", args);
                return requireShellRpc(fwd, 14_000);
            }
            case "virtual.list":
                return virtualList();
            case "virtual.show":
            case "headless.show": {
                ensureShellForVirtual();
                JSONObject fwd = new JSONObject();
                fwd.put("cmd", "virtual.show");
                fwd.put("arguments", args);
                JSONObject resp = requireShellRpc(fwd, 8_000);
                ControlAccessibilityEngine.invalidateCachedSnapshot(
                        args.optInt("displayId", args.optInt("display_id", -1)));
                return resp;
            }
            case "virtual.close":
            case "headless.stop": {
                if (!isShellAlive()) {
                    JSONObject out = new JSONObject();
                    out.put("ok", true);
                    out.put("closed", new JSONArray());
                    return out;
                }
                JSONObject closeArgs = new JSONObject(args.toString());
                if ("headless.stop".equals(cmd) && !closeArgs.has("app") && !closeArgs.has("pkg")) {
                    closeArgs.put("app", args.optString("package", "all"));
                }
                JSONObject fwd = new JSONObject();
                fwd.put("cmd", "virtual.close");
                fwd.put("arguments", closeArgs);
                JSONObject resp = requireShellRpc(fwd, 8_000);
                ControlAccessibilityEngine.invalidateCachedSnapshot(
                        args.optInt("displayId", args.optInt("display_id", -1)));
                return resp;
            }
            case "virtual.resize": {
                ensureShellForVirtual();
                JSONObject fwd = new JSONObject();
                fwd.put("cmd", "virtual.resize");
                fwd.put("arguments", args);
                return requireShellRpc(fwd, 6_000);
            }
            case "virtual.mute": {
                ensureShellForVirtual();
                JSONObject fwd = new JSONObject();
                fwd.put("cmd", "virtual.mute");
                fwd.put("arguments", args);
                return requireShellRpc(fwd, 5_000);
            }
            case "app.open":
                return openApp(args);
            case "url.open":
                return openUrl(args);
            case "clipboard.set":
                return setClipboard(args);
            case "clipboard.get":
                return getClipboard();
            case "volume.set":
                return setVolume(args);
            case "brightness.set":
                return setBrightness(args);
            case "torch.set":
                return setTorch(args);
            case "alarm.set":
                return setAlarm(args);
            case "timer.set":
                return setTimer(args);
            case "reminder.set":
                return setReminder(args);
            case "notification.post":
                return postNotification(args);
            default:
                return errObj("不支持的控制命令: " + cmd);
        }
    }

    private void ensureShellForVirtual() {
        if (!isShellAlive()) {
            ControlShellBootstrapper.ensureStartedBlocking(context, false, 3500L);
        }
    }

    private JSONObject deviceInfo() throws Exception {
        JSONObject info = deviceStatus();
        info.put("platform", "android");
        info.put("kind", "phone");
        info.put("host_platform", "android");
        boolean shellReady = info.optBoolean("shellPrivileged", false);
        boolean projectionReady = info.optBoolean("projectionActive", false);
        info.put("h264_supported", shellReady || projectionReady);
        info.put("projection_supported", Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q);
        info.put("shell_privileged", shellReady);
        info.put("uia_supported", true);
        info.put("virtual_display_supported",
                info.optBoolean("shellPrivileged", false)
                        || info.optBoolean("shizukuGranted", false)
                        || info.optBoolean("rootDetected", false));
        JSONArray actions = new JSONArray();
        for (String act : SUPPORTED_ACTIONS) {
            actions.put(act);
        }
        info.put("actions", actions);
        return info;
    }

    private JSONObject deviceStatus() throws Exception {
        JSONObject status = new JSONObject();
        status.put("ok", true);
        status.put("manufacturer", Build.MANUFACTURER);
        status.put("model", Build.MODEL);
        status.put("androidVersion", Build.VERSION.RELEASE);
        status.put("sdk", Build.VERSION.SDK_INT);

        BatteryManager bm = context.getSystemService(BatteryManager.class);
        int battery = bm != null ? bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) : -1;
        Intent battIntent = context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        if (battery <= 0 && battIntent != null) {
            battery = battIntent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
        }
        int plugged = battIntent == null ? 0 : battIntent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0);
        status.put("battery", battery);
        status.put("charging", plugged != 0);

        status.put("network", queryNetworkType());
        status.put("accessibilityConnected", ControlAccessibilityEngine.isConnected());
        status.put("projectionActive", ControlMediaProjectionService.isReady());
        status.put("projectionStreaming", ControlMediaProjectionService.isStreaming());
        status.put("audioPermissionGranted", ControlMediaProjectionService.hasAudioPermission(context));
        String mpErr = ControlMediaProjectionService.lastError();
        if (mpErr != null && !mpErr.isEmpty()) {
            status.put("lastProjectionError", mpErr);
        }
        status.put("overlayGranted", Settings.canDrawOverlays(context));
        status.put("shizukuAvailable", ControlShellBootstrapper.isShizukuAvailable());
        status.put("shizukuGranted", ControlShellBootstrapper.isShizukuGranted());
        status.put("rootDetected", ControlShellBootstrapper.isRootBinaryDetected());
        status.put("foregroundPackage", ControlAccessibilityEngine.currentForegroundPackage());

        try {
            PackageInfo pi = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
            status.put("agentPackage", pi.packageName);
            status.put("agentVersion", pi.versionName);
        } catch (Throwable ignored) {
        }

        JSONObject shellStatus = callShellRpc(new JSONObject().put("cmd", "shell.status"), 2500);
        if (shellStatus != null && shellStatus.optBoolean("ok", false)) {
            status.put("shellPrivileged", true);
            status.put("screenBlanked", shellStatus.optBoolean("screenBlanked", false));
            status.put("interactive", shellStatus.optBoolean("interactive", true));
            if (shellStatus.has("display")) {
                status.put("display", shellStatus.optJSONObject("display"));
            }
            if (shellStatus.has("virtualDisplays")) {
                status.put("virtualDisplays", shellStatus.optJSONArray("virtualDisplays"));
            }
        } else {
            status.put("shellPrivileged", false);
            status.put("virtualDisplays", new JSONArray());
        }
        return status;
    }

    private JSONObject virtualList() throws Exception {
        if (!isShellAlive()) {
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("shellPrivileged", false);
            out.put("sessions", new JSONArray());
            out.put("count", 0);
            return out;
        }
        JSONObject resp = callShellRpc(new JSONObject().put("cmd", "virtual.list"), 3500);
        if (resp != null && resp.optBoolean("ok", false)) {
            resp.put("shellPrivileged", true);
            return resp;
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("shellPrivileged", false);
        out.put("sessions", new JSONArray());
        out.put("count", 0);
        return out;
    }

    private String queryNetworkType() {
        ConnectivityManager cm = context.getSystemService(ConnectivityManager.class);
        if (cm == null) return "unknown";
        Network net = cm.getActiveNetwork();
        NetworkCapabilities caps = net == null ? null : cm.getNetworkCapabilities(net);
        if (caps == null) return "none";
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) return "wifi";
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) return "cellular";
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) return "ethernet";
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return "vpn";
        return "other";
    }

    private JSONObject uiSnapshot(JSONObject args) throws Exception {
        if (!ControlAccessibilityEngine.isConnected()) {
            return errObj("accessibility_disabled: 请在手机无障碍设置中启用 Astmora 辅助服务");
        }
        int displayId = Math.max(
                Display.DEFAULT_DISPLAY,
                args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)));
        int limit = Math.max(10, Math.min(300, args.optInt("limit", 120)));
        return ControlAccessibilityEngine.snapshotDisplaySync(displayId, limit);
    }

    private JSONObject requestScreenProjection() throws Exception {
        JSONObject out = new JSONObject();
        out.put("ok", true);
        if (isShellAlive()) {
            out.put("alreadyPrivileged", true);
            out.put("shellPrivileged", true);
            out.put("projectionActive", ControlMediaProjectionService.isReady());
            out.put("message", "当前已处于 Root/Shizuku 特权串流模式，无需录屏弹窗");
            return out;
        }
        if (ControlMediaProjectionService.isReady()) {
            out.put("projectionActive", true);
            out.put("alreadyActive", true);
            out.put("message", "流畅投屏授权已就绪");
            return out;
        }
        ControlMediaProjectionService.clearLastError();
        boolean launchedDirect = ControlProjectionPermissionActivity.requestFromRemote(context);
        out.put("projectionActive", false);
        out.put("promptRequested", true);
        out.put("launchedDirect", launchedDirect);
        out.put("message", launchedDirect
                ? "已在手机上弹出系统投屏确认框，请点击「立即开始」"
                : "已在手机通知栏发送投屏授权提醒，请点开通知并同意投屏");
        return out;
    }

    private JSONObject stopScreenProjection() throws Exception {
        ControlMediaProjectionService.stopService(context);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("projectionActive", false);
        return out;
    }

    private JSONObject screenProjectionStatus() throws Exception {
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("projectionActive", ControlMediaProjectionService.isReady());
        out.put("projectionStreaming", ControlMediaProjectionService.isStreaming());
        out.put("audioPermissionGranted", ControlMediaProjectionService.hasAudioPermission(context));
        out.put("shellPrivileged", isShellAlive());
        out.put("accessibilityConnected", ControlAccessibilityEngine.isConnected());
        String mpErr = ControlMediaProjectionService.lastError();
        if (mpErr != null && !mpErr.isEmpty()) {
            out.put("lastProjectionError", mpErr);
        }
        return out;
    }

    private JSONObject screenCapture(JSONObject args, boolean withTargets) throws Exception {
        int displayId = Math.max(
                Display.DEFAULT_DISPLAY,
                args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)));
        int maxEdge = Math.max(
                240,
                Math.min(2400, args.optInt("maxLongEdge", args.optInt("max_long_edge", 1080))));
        int quality = Math.max(20, Math.min(95, args.optInt("quality", 70)));
        boolean omitImage = args.optBoolean("omitImage", args.optBoolean("omit_image", false));
        boolean allowCached = args.optBoolean("allowCached", args.optBoolean("streamPoll", false));

        final AtomicReference<JSONObject> snapRef = new AtomicReference<>(null);
        final CountDownLatch snapLatch = withTargets
                ? startParallelSnapshot(displayId, 120, snapRef)
                : null;

        AtomicReference<String> errRef = new AtomicReference<>(null);
        CaptureFrame frame = captureDisplayFrame(displayId, maxEdge, quality, !omitImage, allowCached, errRef);
        if (snapLatch != null) {
            awaitQuietly(snapLatch, 900L);
        }
        if (frame == null) {
            String reason = errRef.get();
            if (reason == null || reason.isEmpty()) {
                reason = "screen_capture_failed: 无法截取 displayId=" + displayId + " 画面";
            }
            return errObj(reason);
        }
        boolean shellReady = isShellAlive();
        boolean projectionReady = ControlMediaProjectionService.isReady();
        try {
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("displayId", displayId);
            out.put("display_id", displayId);
            out.put("screenWidth", frame.screenW);
            out.put("screenHeight", frame.screenH);
            out.put("screen_width", frame.screenW);
            out.put("screen_height", frame.screenH);
            out.put("imageWidth", frame.imageW);
            out.put("imageHeight", frame.imageH);
            out.put("width", frame.imageW);
            out.put("height", frame.imageH);
            out.put("captureSource", frame.captureSource);
            out.put("cached", frame.fromCache);
            out.put("minIntervalMs", frame.minIntervalMs);
            out.put("shellPrivileged", shellReady);
            out.put("projectionActive", projectionReady);
            out.put("h264Ready", shellReady || (displayId == Display.DEFAULT_DISPLAY && projectionReady));
            if (!omitImage && frame.jpegBase64 != null && !frame.jpegBase64.isEmpty()) {
                out.put("mime", "image/jpeg");
                out.put("imageBase64", frame.jpegBase64);
                out.put("image_b64", frame.jpegBase64);
            }
            if (withTargets) {
                JSONObject snap = snapRef.get();
                if (snap != null && snap.optBoolean("ok", false)) {
                    out.put("snapshotId", snap.optString("snapshotId", ""));
                    out.put("foregroundPackage", snap.optString("foregroundPackage", ""));
                    out.put("targets", snap.optJSONArray("targets"));
                    out.put("targetCount", snap.optInt("targetCount", 0));
                }
            }
            return out;
        } finally {
            if (frame.bitmap != null && !frame.bitmap.isRecycled()) {
                frame.bitmap.recycle();
            }
        }
    }

    private JSONObject uiScreen(JSONObject args) throws Exception {
        int displayId = Math.max(
                Display.DEFAULT_DISPLAY,
                args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)));
        int lineLimit = Math.max(1, Math.min(300, args.optInt("lineLimit", args.optInt("line_limit", 80))));
        int maxEdge = Math.max(
                240,
                Math.min(2000, args.optInt("maxLongEdge", args.optInt("max_long_edge", 960))));
        int quality = Math.max(20, Math.min(95, args.optInt("quality", 65)));
        boolean omitImage = args.optBoolean("omitImage", args.optBoolean("omit_image", false));

        final AtomicReference<JSONObject> snapRef = new AtomicReference<>(null);
        final CountDownLatch snapLatch = startParallelSnapshot(displayId, 120, snapRef);

        AtomicReference<String> errRef = new AtomicReference<>(null);
        CaptureFrame frame = captureDisplayFrame(displayId, maxEdge, quality, !omitImage, false, errRef);
        if (frame == null || frame.bitmap == null) {
            awaitQuietly(snapLatch, 500L);
            String reason = errRef.get();
            if (reason == null || reason.isEmpty()) {
                reason = "ui_screen_failed: 无法截取 displayId=" + displayId + " 画面";
            }
            return errObj(reason);
        }
        try {
            JSONObject ocr = ControlOcrHelper.recognizeBitmapSync(
                    frame.bitmap, frame.screenW, frame.screenH, 8000L);
            awaitQuietly(snapLatch, 900L);

            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("displayId", displayId);
            out.put("display_id", displayId);
            out.put("screenWidth", frame.screenW);
            out.put("screenHeight", frame.screenH);
            out.put("screen_width", frame.screenW);
            out.put("screen_height", frame.screenH);
            out.put("imageWidth", frame.imageW);
            out.put("imageHeight", frame.imageH);
            out.put("width", frame.imageW);
            out.put("height", frame.imageH);
            if (!omitImage && frame.jpegBase64 != null && !frame.jpegBase64.isEmpty()) {
                out.put("mime", "image/jpeg");
                out.put("imageBase64", frame.jpegBase64);
                out.put("image_b64", frame.jpegBase64);
            }

            JSONObject snap = snapRef.get();
            if (snap != null && snap.optBoolean("ok", false)) {
                out.put("snapshotId", snap.optString("snapshotId", ""));
                out.put("package", snap.optString("package", ""));
                out.put("foregroundPackage", snap.optString("foregroundPackage", ""));
                out.put("targets", snap.optJSONArray("targets"));
                out.put("targetCount", snap.optInt("targetCount", 0));
            } else {
                out.put("foregroundPackage",
                        displayId == Display.DEFAULT_DISPLAY ? ControlAccessibilityEngine.currentForegroundPackage() : "");
                out.put("targets", new JSONArray());
                out.put("targetCount", 0);
            }

            if (ocr != null) {
                ControlOcrHelper.attachScreenLines(out, ocr, lineLimit);
            } else {
                out.put("lines", new JSONArray());
                out.put("lineCount", 0);
                out.put("ocrText", "");
                out.put("ocrTruncated", false);
            }
            return out;
        } finally {
            if (!frame.bitmap.isRecycled()) {
                frame.bitmap.recycle();
            }
        }
    }

    private CountDownLatch startParallelSnapshot(
            int displayId, int limit, AtomicReference<JSONObject> outRef) {
        CountDownLatch latch = new CountDownLatch(1);
        if (!ControlAccessibilityEngine.isConnected()) {
            latch.countDown();
            return latch;
        }
        Thread t = new Thread(() -> {
            try {
                outRef.set(ControlAccessibilityEngine.snapshotDisplaySync(displayId, limit));
            } catch (Throwable ignored) {
            } finally {
                latch.countDown();
            }
        }, "astmora-a11y-snap");
        t.setDaemon(true);
        t.start();
        return latch;
    }

    private static void awaitQuietly(CountDownLatch latch, long timeoutMs) {
        try {
            latch.await(timeoutMs, TimeUnit.MILLISECONDS);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }

    private JSONObject uiAction(JSONObject args) throws Exception {
        int did = args != null
                ? Math.max(Display.DEFAULT_DISPLAY, args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)))
                : Display.DEFAULT_DISPLAY;
        if (did > Display.DEFAULT_DISPLAY) {
            ensureShellForVirtual();
        }
        ControlAccessibilityEngine.ShellRpcInvoker shellInvoker = req -> callShellRpc(req, 6000);
        boolean shellAvailable = isShellAlive();
        String opRaw = args != null
                ? args.optString("operation", args.optString("action", "")).trim().toLowerCase()
                : "";
        boolean isRawShellPointerOp = "touch_down".equals(opRaw)
                || "touch_move".equals(opRaw)
                || "touch_up".equals(opRaw)
                || "touch_cancel".equals(opRaw)
                || "wheel".equals(opRaw)
                || "pinch".equals(opRaw)
                || opRaw.startsWith("mouse_");
        boolean humanDirect = args != null && args.optBoolean("humanDirect", false);
        if (isRawShellPointerOp && shellAvailable) {
            JSONObject shellReq = new JSONObject();
            shellReq.put("cmd", "shell.input");
            shellReq.put("arguments", args);
            return requireShellRpc(shellReq, 6000);
        }
        if (ControlAccessibilityEngine.isConnected()) {
            if (humanDirect && !shellAvailable) {
                return ControlAccessibilityEngine.performDirectHumanInputSync(args);
            }
            return ControlAccessibilityEngine.performAgentActionSync(args, shellAvailable, shellInvoker);
        }
        if (shellAvailable) {
            JSONObject shellReq = new JSONObject();
            shellReq.put("cmd", "shell.input");
            shellReq.put("arguments", args);
            return requireShellRpc(shellReq, 6000);
        }
        return errObj("accessibility_disabled: 无障碍未连接且特权 Shell 引擎未启动");
    }

    private JSONObject uiSteps(JSONObject args) throws Exception {
        if (!ControlAccessibilityEngine.isConnected()) {
            return errObj("accessibility_disabled: 批量 ui.steps 需要先开启 Astmora 无障碍服务");
        }
        int did = args != null
                ? Math.max(Display.DEFAULT_DISPLAY, args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)))
                : Display.DEFAULT_DISPLAY;
        if (did > Display.DEFAULT_DISPLAY) {
            ensureShellForVirtual();
        }
        ControlAccessibilityEngine.ShellRpcInvoker shellInvoker = req -> callShellRpc(req, 6000);
        return ControlAccessibilityEngine.performAgentStepsSync(args, isShellAlive(), shellInvoker);
    }

    private static final class CaptureFrame {
        final Bitmap bitmap;
        final String jpegBase64;
        final int screenW;
        final int screenH;
        final int imageW;
        final int imageH;
        final String captureSource;
        final boolean fromCache;
        final long minIntervalMs;

        CaptureFrame(
                Bitmap bitmap,
                String jpegBase64,
                int screenW,
                int screenH,
                int imageW,
                int imageH,
                String captureSource,
                boolean fromCache,
                long minIntervalMs) {
            this.bitmap = bitmap;
            this.jpegBase64 = jpegBase64;
            this.screenW = screenW;
            this.screenH = screenH;
            this.imageW = imageW;
            this.imageH = imageH;
            this.captureSource = captureSource;
            this.fromCache = fromCache;
            this.minIntervalMs = minIntervalMs;
        }
    }

    private CaptureFrame captureDisplayFrame(
            int displayId,
            int maxEdge,
            int quality,
            boolean encodeJpeg,
            boolean allowCached,
            AtomicReference<String> errOut) {
        String a11yError = null;
        // 1. 物理主屏：若特权 Shell 未运行，优先走 API 30+ 无障碍截屏（带 1050ms 智能节流与缓存兜底）；
        // 若特权 Shell 已运行，优先走 Shell（无 1Hz 频率上限）再兜底无障碍。
        boolean shellAlive = isShellAlive();
        if (displayId == Display.DEFAULT_DISPLAY && !shellAlive) {
            if (ControlAccessibilityEngine.isConnected()) {
                AtomicReference<String> localErr = new AtomicReference<>(null);
                CaptureFrame a11yFrame = captureViaAccessibilityScreenshot(
                        displayId, maxEdge, quality, encodeJpeg, 2600L, allowCached, localErr);
                if (a11yFrame != null) {
                    return a11yFrame;
                }
                a11yError = localErr.get();
            } else {
                a11yError = "accessibility_disabled: 请在手机无障碍设置中启用 Astmora 辅助服务";
            }
        }

        // 2. 虚拟屏或特权 Shell 可用时走 UID 2000 AstmoraShellHostMain（ImageReader ~15ms / raw screencap）
        if (shellAlive || displayId != Display.DEFAULT_DISPLAY) {
            try {
                JSONObject capArgs = new JSONObject();
                capArgs.put("displayId", displayId);
                capArgs.put("maxLongEdge", maxEdge);
                capArgs.put("quality", quality);
                JSONObject shellReq = new JSONObject();
                shellReq.put("cmd", "shell.screencap");
                shellReq.put("arguments", capArgs);
                JSONObject resp = callShellRpc(shellReq, 6000);
                if (resp != null && resp.optBoolean("ok", false)) {
                    String b64 = resp.optString("imageBase64", "");
                    if (!b64.isEmpty()) {
                        byte[] bytes = Base64.decode(b64, Base64.DEFAULT);
                        Bitmap bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.length);
                        if (bmp != null) {
                            return new CaptureFrame(
                                    bmp,
                                    encodeJpeg ? b64 : "",
                                    resp.optInt("screenWidth", bmp.getWidth()),
                                    resp.optInt("screenHeight", bmp.getHeight()),
                                    resp.optInt("imageWidth", bmp.getWidth()),
                                    resp.optInt("imageHeight", bmp.getHeight()),
                                    "shell",
                                    false,
                                    0L);
                        }
                    }
                }
            } catch (Throwable t) {
                Log.w(TAG, "shell.screencap fallback: " + t.getMessage());
            }
        }

        // 3. 兜底：若走 Shell 失败且无障碍已连，再试一次无障碍截屏
        if (ControlAccessibilityEngine.isConnected() && a11yError == null) {
            AtomicReference<String> localErr = new AtomicReference<>(null);
            CaptureFrame a11yFrame = captureViaAccessibilityScreenshot(
                    displayId, maxEdge, quality, encodeJpeg, 3000L, allowCached, localErr);
            if (a11yFrame != null) {
                return a11yFrame;
            }
            a11yError = localErr.get();
        }
        if (errOut != null && a11yError != null && !a11yError.isEmpty()) {
            errOut.set(a11yError);
        }
        return null;
    }

    private CaptureFrame captureViaAccessibilityScreenshot(
            int displayId,
            int maxEdge,
            int quality,
            boolean encodeJpeg,
            long timeoutMs,
            boolean allowCached,
            AtomicReference<String> errOut) {
        ControlAccessibilityEngine.ScreenshotOutcome outcome =
                ControlAccessibilityEngine.takeScreenshotDetailedSync(displayId, timeoutMs, allowCached);
        if (outcome == null || outcome.bitmap == null) {
            if (errOut != null && outcome != null && outcome.errorReason != null && !outcome.errorReason.isEmpty()) {
                errOut.set(outcome.errorReason);
            }
            return null;
        }
        Bitmap full = outcome.bitmap;
        int sw = full.getWidth();
        int sh = full.getHeight();
        float scale = Math.min(1.0f, maxEdge / (float) Math.max(1, Math.max(sw, sh)));
        Bitmap scaled = scale < 0.999f
                ? Bitmap.createScaledBitmap(
                        full, Math.max(2, Math.round(sw * scale)), Math.max(2, Math.round(sh * scale)), true)
                : full;
        if (scaled != full) {
            full.recycle();
        }
        if (!encodeJpeg) {
            return new CaptureFrame(
                    scaled, "", sw, sh, scaled.getWidth(), scaled.getHeight(), "accessibility", outcome.fromCache, 1050L);
        }
        ByteArrayOutputStream bos = new ByteArrayOutputStream();
        if (scaled.compress(Bitmap.CompressFormat.JPEG, quality, bos)) {
            String b64 = Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP);
            return new CaptureFrame(
                    scaled, b64, sw, sh, scaled.getWidth(), scaled.getHeight(), "accessibility", outcome.fromCache, 1050L);
        }
        scaled.recycle();
        if (errOut != null) {
            errOut.set("screen_capture_encode_failed: JPEG 压缩失败");
        }
        return null;
    }

    private JSONObject listApps() throws Exception {
        if (isShellAlive()) {
            JSONObject resp = callShellRpc(new JSONObject().put("cmd", "shell.apps"), 5000);
            if (resp != null && resp.optBoolean("ok", false)) {
                return resp;
            }
        }
        return listAppsFallback();
    }

    private JSONObject listAppsFallback() throws Exception {
        PackageManager pm = context.getPackageManager();
        Intent probe = new Intent(Intent.ACTION_MAIN);
        probe.addCategory(Intent.CATEGORY_LAUNCHER);
        List<ResolveInfo> list = pm.queryIntentActivities(probe, 0);
        LinkedHashMap<String, JSONObject> unique = new LinkedHashMap<>();
        if (list != null) {
            for (ResolveInfo ri : list) {
                if (ri == null || ri.activityInfo == null) continue;
                String pkg = ri.activityInfo.packageName;
                if (pkg == null || unique.containsKey(pkg)) continue;
                CharSequence cs = ri.loadLabel(pm);
                String label = cs == null ? pkg : cs.toString().trim();
                JSONObject item = new JSONObject();
                item.put("pkg", pkg);
                item.put("label", label.isEmpty() ? pkg : label);
                unique.put(pkg, item);
            }
        }
        JSONArray arr = new JSONArray();
        for (JSONObject item : unique.values()) {
            arr.put(item);
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("apps", arr);
        out.put("count", arr.length());
        return out;
    }

    private JSONObject openApp(JSONObject args) throws Exception {
        PackageManager pm = context.getPackageManager();
        String pkg = args.optString("package", args.optString("pkg", "")).trim();
        String label = args.optString("label", args.optString("app", "")).trim();
        if (pkg.isEmpty() && !label.isEmpty()) {
            if (label.contains(".") && !label.contains(" ") && pm.getLaunchIntentForPackage(label) != null) {
                pkg = label;
            } else {
                Intent probe = new Intent(Intent.ACTION_MAIN);
                probe.addCategory(Intent.CATEGORY_LAUNCHER);
                List<ResolveInfo> list = pm.queryIntentActivities(probe, 0);
                if (list != null) {
                    for (ResolveInfo ri : list) {
                        if (ri == null || ri.activityInfo == null) continue;
                        CharSequence raw = ri.loadLabel(pm);
                        String name = raw == null ? "" : raw.toString().trim();
                        if (name.equalsIgnoreCase(label)) {
                            pkg = ri.activityInfo.packageName;
                            break;
                        }
                    }
                    if (pkg.isEmpty()) {
                        for (ResolveInfo ri : list) {
                            if (ri == null || ri.activityInfo == null) continue;
                            CharSequence raw = ri.loadLabel(pm);
                            String name = raw == null ? "" : raw.toString().trim();
                            if (name.toLowerCase().contains(label.toLowerCase())) {
                                pkg = ri.activityInfo.packageName;
                                break;
                            }
                        }
                    }
                }
            }
        }
        if (pkg.isEmpty()) {
            return errObj("app_not_found: 未找到应用 " + label);
        }
        Intent launch = pm.getLaunchIntentForPackage(pkg);
        if (launch == null) {
            return errObj("app_not_found: 无法启动包名 " + pkg);
        }
        launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        // fb_6fb93aa309a5 + fb_5da02119ef5d A: startActivity 成功不代表前台切换成功
        // （通知栏下拉/抽屉打开态前台是 com.android.systemui），必须回读前台包名自证。
        context.startActivity(launch);
        return verifyForegroundSwitch(pkg, label, launch, 0);
    }

    private JSONObject openUrl(JSONObject args) throws Exception {
        String value = args.optString("url", "").trim();
        if (value.isEmpty()) {
            return errObj("url_invalid: 缺少 url");
        }
        Uri uri = Uri.parse(value);
        if (uri.getScheme() == null || uri.getScheme().trim().isEmpty()) {
            return errObj("url_invalid: 缺少协议头");
        }
        Intent intent = new Intent(Intent.ACTION_VIEW, uri);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(intent);
        // fb_6fb93aa309a5: 同 openApp —— 回读前台验证浏览器确实接管前台。
        return verifyForegroundSwitch(null, value, intent, 0);
    }

    /**
     * fb_6fb93aa309a5 + fb_5da02119ef5d A：startActivity 后回读前台包名，最多重试一轮。
     * - 目标包在前台 → ok=true + foregroundVerified=true（open_url 要求离开 systemui/原前台）。
     * - 前台仍是 com.android.systemui（通知栏/抽屉遮挡）→ back 收起后重试一次 startActivity。
     * - 仍不在前台 → ok=false + foregroundVerified=false + foreground_mismatch=true
     *   + actualForegroundPackage + 指引文案。
     */
    private JSONObject verifyForegroundSwitch(
            String expectedPkg, String label, Intent launch, int retryRound) throws Exception {
        final long deadline = SystemClock.elapsedRealtime() + FOREGROUND_VERIFY_TIMEOUT_MS;
        String beforePkg = ControlAccessibilityEngine.currentForegroundPackage();
        String fg = "";
        while (true) {
            fg = ControlAccessibilityEngine.currentForegroundPackage();
            boolean matched = expectedPkg != null
                    ? fg.equals(expectedPkg)
                    : (!fg.isEmpty() && !fg.equals(beforePkg)
                        && !"com.android.systemui".equals(fg) && !"android".equals(fg));
            if (matched) {
                JSONObject out = new JSONObject();
                out.put("ok", true);
                if (expectedPkg != null) {
                    out.put("package", expectedPkg);
                } else {
                    out.put("url", label);
                }
                out.put("foregroundPackage", fg);
                out.put("foregroundVerified", true);
                if (expectedPkg != null && label != null && !label.isEmpty()) {
                    out.put("label", label);
                }
                if (retryRound > 0) {
                    out.put("retried", true);
                }
                return out;
            }
            if (SystemClock.elapsedRealtime() >= deadline) {
                break;
            }
            try {
                Thread.sleep(120);
            } catch (InterruptedException ie) {
                Thread.currentThread().interrupt();
                break;
            }
        }
        // 通知栏/抽屉遮挡：systemui 在前台压住了新启动的 Activity → back 收起重试一轮。
        if (retryRound == 0
                && ("com.android.systemui".equals(fg) || fg.isEmpty())
                && dismissOverlaysOnce()) {
            try {
                Thread.sleep(200);
            } catch (InterruptedException ie) {
                Thread.currentThread().interrupt();
            }
            context.startActivity(launch);
            return verifyForegroundSwitch(expectedPkg, label, launch, 1);
        }
        JSONObject out = new JSONObject();
        out.put("ok", false);
        out.put("error", "app_foreground_not_switched: 前台仍为 "
                + (fg.isEmpty() ? "(unknown)" : fg)
                + "，目标应用未能接管前台（可能被通知栏/抽屉遮挡，或应用启动被系统拦截）。"
                + "可先执行 back/home 收起通知栏后重试。");
        out.put("foregroundPackage", fg.isEmpty() ? "" : fg);
        out.put("actualForegroundPackage", fg.isEmpty() ? "" : fg);
        out.put("foregroundVerified", false);
        out.put("foreground_mismatch", true);
        if (expectedPkg != null) {
            out.put("package", expectedPkg);
        } else {
            out.put("url", label);
        }
        return out;
    }

    /**
     * 收起通知栏/抽屉：优先走无障碍 GLOBAL_ACTION_BACK；无障碍未连接时退回 shell input back。
     */
    private boolean dismissOverlaysOnce() {
        try {
            if (ControlAccessibilityEngine.isConnected()) {
                JSONObject backArgs = new JSONObject().put("operation", "back");
                JSONObject res = ControlAccessibilityEngine.performAgentActionSync(
                        backArgs, isShellAlive(), req -> {
                            try {
                                return callShellRpc(req, 4000);
                            } catch (Throwable t) {
                                return null;
                            }
                        });
                return res != null && res.optBoolean("ok", false);
            }
            if (isShellAlive()) {
                JSONObject shellReq = new JSONObject();
                shellReq.put("cmd", "shell.input");
                shellReq.put("arguments", new JSONObject().put("operation", "back"));
                JSONObject resp = callShellRpc(shellReq, 4000);
                return resp != null && resp.optBoolean("ok", false);
            }
        } catch (Throwable ignored) {
        }
        return false;
    }

    private JSONObject setClipboard(JSONObject args) throws Exception {
        String text = args.optString("text", "");
        if (isShellAlive()) {
            try {
                JSONObject shellArgs = new JSONObject();
                shellArgs.put("operation", "clipboard_set");
                shellArgs.put("text", text);
                if (args.has("paste")) {
                    shellArgs.put("paste", args.optBoolean("paste", false));
                }
                JSONObject shellReq = new JSONObject();
                shellReq.put("cmd", "shell.input");
                shellReq.put("arguments", shellArgs);
                JSONObject resp = callShellRpc(shellReq, 3000);
                if (resp != null && resp.optBoolean("ok", false)) {
                    JSONObject out = new JSONObject();
                    out.put("ok", true);
                    out.put("characters", text.length());
                    out.put("source", "shell");
                    return out;
                }
            } catch (Throwable ignored) {
            }
        }
        CountDownLatch latch = new CountDownLatch(1);
        AtomicReference<Throwable> err = new AtomicReference<>(null);
        mainHandler.post(() -> {
            try {
                ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
                if (cm != null) {
                    cm.setPrimaryClip(ClipData.newPlainText("Astmora", text));
                }
            } catch (Throwable t) {
                err.set(t);
            } finally {
                latch.countDown();
            }
        });
        latch.await(2, TimeUnit.SECONDS);
        if (err.get() != null) {
            return errObj("clipboard_set_failed: " + err.get().getMessage());
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("characters", text.length());
        return out;
    }

    private JSONObject getClipboard() throws Exception {
        // Android 10+ silently returns null from ClipboardManager.getPrimaryClip() when the app
        // is not the focused foreground window. Query the privileged shell host first when alive.
        if (isShellAlive()) {
            try {
                JSONObject shellReq = new JSONObject();
                shellReq.put("cmd", "shell.input");
                shellReq.put("arguments", new JSONObject().put("operation", "clipboard_get"));
                JSONObject resp = callShellRpc(shellReq, 3000);
                if (resp != null && resp.optBoolean("ok", false) && resp.has("text")) {
                    JSONObject out = new JSONObject();
                    out.put("ok", true);
                    out.put("text", resp.optString("text", ""));
                    out.put("source", "shell");
                    return out;
                }
            } catch (Throwable ignored) {
            }
        }
        CountDownLatch latch = new CountDownLatch(1);
        AtomicReference<String> holder = new AtomicReference<>("");
        mainHandler.post(() -> {
            try {
                ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
                if (cm != null) {
                    ClipData clip = cm.getPrimaryClip();
                    if (clip != null && clip.getItemCount() > 0) {
                        CharSequence cs = clip.getItemAt(0).coerceToText(context);
                        if (cs != null) {
                            holder.set(cs.toString());
                        }
                    }
                }
            } catch (Throwable ignored) {
            } finally {
                latch.countDown();
            }
        });
        latch.await(2, TimeUnit.SECONDS);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("text", holder.get());
        return out;
    }

    private JSONObject setVolume(JSONObject args) throws Exception {
        int level = args.optInt("level", -1);
        if (level < 0 || level > 100) {
            return errObj("volume_invalid: level 需在 0..100");
        }
        String streamName = args.optString("stream", "music").trim().toLowerCase();
        int stream;
        switch (streamName) {
            case "alarm":
                stream = AudioManager.STREAM_ALARM;
                break;
            case "ring":
                stream = AudioManager.STREAM_RING;
                break;
            case "notification":
                stream = AudioManager.STREAM_NOTIFICATION;
                break;
            case "system":
                stream = AudioManager.STREAM_SYSTEM;
                break;
            case "call":
                stream = AudioManager.STREAM_VOICE_CALL;
                break;
            case "media":
            case "music":
                stream = AudioManager.STREAM_MUSIC;
                break;
            default:
                return errObj("volume_invalid: 不支持的音频通道 " + streamName);
        }
        AudioManager am = (AudioManager) context.getSystemService(Context.AUDIO_SERVICE);
        if (am == null) return errObj("audio_service_unavailable");
        int max = am.getStreamMaxVolume(stream);
        int target = Math.max(0, Math.min(max, Math.round((level / 100f) * max)));
        am.setStreamVolume(stream, target, 0);
        int actual = max > 0 ? Math.round((am.getStreamVolume(stream) / (float) max) * 100f) : 0;
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("stream", streamName);
        out.put("level", actual);
        return out;
    }

    private JSONObject setBrightness(JSONObject args) throws Exception {
        int level = args.optInt("level", -1);
        if (level < 1 || level > 100) {
            return errObj("brightness_invalid: level 需在 1..100");
        }
        if (!Settings.System.canWrite(context)) {
            Intent settings = new Intent(Settings.ACTION_MANAGE_WRITE_SETTINGS);
            settings.setData(Uri.fromParts("package", context.getPackageName(), null));
            settings.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(settings);
            return errObj("write_settings_required: 请在手机授权 Astmora 修改系统设置");
        }
        int target = Math.max(1, Math.min(255, Math.round((level / 100f) * 254f)));
        Settings.System.putInt(context.getContentResolver(), Settings.System.SCREEN_BRIGHTNESS_MODE,
                Settings.System.SCREEN_BRIGHTNESS_MODE_MANUAL);
        Settings.System.putInt(context.getContentResolver(), Settings.System.SCREEN_BRIGHTNESS, target);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("level", level);
        return out;
    }

    private JSONObject setTorch(JSONObject args) throws Exception {
        if (context.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return errObj("permission_required: 需要授予 Astmora 相机权限才能控制手电筒");
        }
        CameraManager cm = (CameraManager) context.getSystemService(Context.CAMERA_SERVICE);
        if (cm == null) return errObj("camera_service_unavailable");
        String torchId = null;
        for (String id : cm.getCameraIdList()) {
            Boolean hasFlash = cm.getCameraCharacteristics(id).get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
            if (Boolean.TRUE.equals(hasFlash)) {
                torchId = id;
                break;
            }
        }
        if (torchId == null) return errObj("camera_no_flash");
        boolean enabled = args.has("enabled")
                ? args.optBoolean("enabled", true)
                : args.optBoolean("on", true);
        cm.setTorchMode(torchId, enabled);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("enabled", enabled);
        out.put("cameraId", torchId);
        return out;
    }

    private JSONObject setAlarm(JSONObject args) throws Exception {
        int hour = args.optInt("hour", -1);
        int minute = args.optInt("minute", -1);
        if (hour < 0 || hour > 23 || minute < 0 || minute > 59) {
            return errObj("alarm_invalid: hour(0..23) 或 minute(0..59) 非法");
        }
        Intent alarm = new Intent(AlarmClock.ACTION_SET_ALARM);
        alarm.putExtra(AlarmClock.EXTRA_HOUR, hour);
        alarm.putExtra(AlarmClock.EXTRA_MINUTES, minute);
        String msg = args.optString("message", args.optString("label", "")).trim();
        if (!msg.isEmpty()) alarm.putExtra(AlarmClock.EXTRA_MESSAGE, msg);
        alarm.putExtra(AlarmClock.EXTRA_VIBRATE, args.optBoolean("vibrate", true));
        alarm.putExtra(AlarmClock.EXTRA_SKIP_UI, args.optBoolean("skipUi", true));
        alarm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(alarm);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("hour", hour);
        out.put("minute", minute);
        return out;
    }

    private JSONObject setTimer(JSONObject args) throws Exception {
        int seconds = args.optInt("seconds", -1);
        if (seconds < 1 || seconds > 86400) {
            return errObj("timer_invalid: seconds 需在 1..86400");
        }
        Intent timer = new Intent(AlarmClock.ACTION_SET_TIMER);
        timer.putExtra(AlarmClock.EXTRA_LENGTH, seconds);
        String msg = args.optString("message", args.optString("label", "")).trim();
        if (!msg.isEmpty()) timer.putExtra(AlarmClock.EXTRA_MESSAGE, msg);
        timer.putExtra(AlarmClock.EXTRA_VIBRATE, args.optBoolean("vibrate", true));
        timer.putExtra(AlarmClock.EXTRA_SKIP_UI, args.optBoolean("skipUi", true));
        timer.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(timer);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("seconds", seconds);
        return out;
    }

    private JSONObject setReminder(JSONObject args) throws Exception {
        if (args.has("hour") && args.has("minute")) {
            return setAlarm(args);
        }
        int minutes = Math.max(1, args.optInt("minutes", 10));
        Calendar cal = Calendar.getInstance();
        cal.add(Calendar.MINUTE, minutes);
        JSONObject alarmArgs = new JSONObject();
        alarmArgs.put("hour", cal.get(Calendar.HOUR_OF_DAY));
        alarmArgs.put("minute", cal.get(Calendar.MINUTE));
        alarmArgs.put("message", args.optString("title", args.optString("message", "提醒")));
        return setAlarm(alarmArgs);
    }

    private JSONObject postNotification(JSONObject args) throws Exception {
        if (Build.VERSION.SDK_INT >= 33
                && context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            return errObj("permission_required: 需要授予 Astmora 通知权限");
        }
        String title = args.optString("title", "Astmora 通知").trim();
        String body = args.optString("body", "").trim();
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) return errObj("notification_service_unavailable");
        NotificationChannel ch = new NotificationChannel(
                CONTROL_NOTIF_CHANNEL, "Astmora 远控通知", NotificationManager.IMPORTANCE_HIGH);
        nm.createNotificationChannel(ch);
        Notification notif = new Notification.Builder(context, CONTROL_NOTIF_CHANNEL)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(new Notification.BigTextStyle().bigText(body))
                .setSmallIcon(R.drawable.ic_stat_astmora)
                .setAutoCancel(true)
                .build();
        int id = NOTIF_SEQ.incrementAndGet();
        nm.notify(id, notif);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("notificationId", id);
        out.put("title", title);
        out.put("body", body);
        return out;
    }

    public static boolean isShellAlive() {
        try (Socket s = new Socket()) {
            s.connect(new InetSocketAddress("127.0.0.1", SHELL_LOOPBACK_PORT), 350);
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    public static JSONObject callShellRpc(JSONObject req, int timeoutMs) {
        try (Socket s = new Socket()) {
            s.connect(new InetSocketAddress("127.0.0.1", SHELL_LOOPBACK_PORT), 1200);
            s.setSoTimeout(Math.max(1000, timeoutMs));
            String line = "RPC " + req.toString().replace('\n', ' ').replace('\r', ' ') + "\n";
            OutputStream out = s.getOutputStream();
            out.write(line.getBytes(StandardCharsets.UTF_8));
            out.flush();
            BufferedReader br = new BufferedReader(
                    new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            String resp = br.readLine();
            if (resp != null && !resp.trim().isEmpty()) {
                return new JSONObject(resp.trim());
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private static JSONObject requireShellRpc(JSONObject req, int timeoutMs) throws Exception {
        JSONObject resp = callShellRpc(req, timeoutMs);
        if (resp == null) {
            return errObj("shell_host_unavailable: 需要 Shizuku 或 Root 授权以启动 Astmora Shell 特权引擎");
        }
        return resp;
    }

    private static JSONObject errObj(String msg) throws Exception {
        JSONObject out = new JSONObject();
        out.put("ok", false);
        out.put("error", msg);
        return out;
    }

    private static String safeErrJson(Throwable t) {
        String msg = t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
        JSONObject err = new JSONObject();
        try {
            err.put("ok", false);
            err.put("error", msg);
        } catch (Throwable ignored) {
        }
        return err.toString();
    }
}
