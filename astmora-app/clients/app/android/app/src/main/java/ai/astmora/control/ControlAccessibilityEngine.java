package ai.astmora.control;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.GestureDescription;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Path;
import android.graphics.Rect;
import android.hardware.HardwareBuffer;
import android.media.AudioManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Process;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.util.SparseArray;
import android.view.Display;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.regex.Pattern;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Astmora 原生无障碍语义树感知与动作执行引擎：
 * - 支持多屏（含 TRUSTED 平行虚拟屏 displayId）无障碍窗口遍历与目标快照缓存；
 * - 支持语义点击、文本匹配、输入框填充、坐标点击/滑动/滚动、全局导航键及 1..10 步批量执行；
 * - 优先走 UID 2000 `AstmoraShellHostMain` 原生 InputManager 注入，无特权时自动回退无障碍手势；
 * - 内置高风险支付确认与密码/生物识别界面拦截护栏（需显式 confirmSensitive 放行）。
 */
public final class ControlAccessibilityEngine {
    public static final int EDIT_INSERT_CHAR = 1;
    public static final int EDIT_BACKSPACE = 2;
    public static final int EDIT_FORWARD_DELETE = 3;
    public static final int EDIT_ENTER = 4;
    public static final int EDIT_PASTE = 5;
    public static final int EDIT_COPY = 6;
    public static final int EDIT_CUT = 7;
    public static final int EDIT_SELECT_ALL = 8;
    public static final int EDIT_DPAD_UP = 9;
    public static final int EDIT_DPAD_DOWN = 10;
    public static final int EDIT_DPAD_LEFT = 11;
    public static final int EDIT_DPAD_RIGHT = 12;
    public static final int EDIT_TAB = 13;
    public static final int EDIT_PAGE_UP = 14;
    public static final int EDIT_PAGE_DOWN = 15;
    public static final int EDIT_MOVE_END = 16;
    public static final int EDIT_MOVE_HOME = 17;

    public interface Host {
        AccessibilityService getService();
        String getCurrentForegroundPackage();
        void performTap(int x, int y, int durationMs);
        void performSwipe(int x0, int y0, int x1, int y1, int durationMs);
    }

    public interface ShellRpcInvoker {
        JSONObject invoke(JSONObject req);
    }

    private static final long MIN_A11Y_SCREENSHOT_INTERVAL_MS = 1050L;
    private static final long MAX_A11Y_CACHE_AGE_MS = 15_000L;
    private static final Object SCREENSHOT_LOCK = new Object();
    private static long lastScreenshotCallElapsedMs = 0L;
    private static long cachedScreenshotElapsedMs = 0L;
    private static int cachedScreenshotDisplayId = Display.DEFAULT_DISPLAY;
    private static Bitmap cachedScreenshotBitmap = null;

    public static final class ScreenshotOutcome {
        public final Bitmap bitmap;
        public final boolean fromCache;
        public final int errorCode;
        public final String errorReason;
        public final long retryAfterMs;

        ScreenshotOutcome(Bitmap bitmap, boolean fromCache, int errorCode, String errorReason, long retryAfterMs) {
            this.bitmap = bitmap;
            this.fromCache = fromCache;
            this.errorCode = errorCode;
            this.errorReason = errorReason;
            this.retryAfterMs = retryAfterMs;
        }
    }

    private static volatile Host host;
    private static final Object AGENT_UI_LOCK = new Object();
    private static int snapshotSeq = 0;
    private static String cachedSnapshotId = null;
    private static int cachedSnapshotDisplayId = Display.DEFAULT_DISPLAY;
    private static long cachedSnapshotAtMs = 0L;
    private static ArrayList<AccessibilityNodeInfo> cachedNodes = null;

    private static final Pattern PAY_CONFIRM = Pattern.compile(
            "^(?:确认支付|确认付款|立即支付|立即付款|马上支付|马上付款|同意支付|同意付款|确认并支付|确认并付款)(?:\\s*[¥￥].*)?$"
                    + "|^(?:pay now|confirm payment|confirm and pay)$",
            Pattern.CASE_INSENSITIVE);
    private static final Pattern BIOMETRIC_PROMPT = Pattern.compile(
            "请验证.{0,6}(?:指纹|面容|人脸)|请进行.{0,6}(?:指纹|面容|人脸)|触摸.{0,4}指纹|验证(?:指纹|面容|人脸)|fingerprint|face\\s*id|face\\s*unlock|biometric",
            Pattern.CASE_INSENSITIVE);

    private ControlAccessibilityEngine() {}

    public static void attach(Host h) {
        host = h;
    }

    public static void detach(Host h) {
        if (host == h) {
            host = null;
            invalidateCachedSnapshot(-1);
            clearScreenshotCache();
        }
    }

    public static void clearScreenshotCache() {
        synchronized (SCREENSHOT_LOCK) {
            if (cachedScreenshotBitmap != null && !cachedScreenshotBitmap.isRecycled()) {
                cachedScreenshotBitmap.recycle();
            }
            cachedScreenshotBitmap = null;
            cachedScreenshotElapsedMs = 0L;
        }
    }

    public static boolean isConnected() {
        Host h = host;
        return h != null && h.getService() != null;
    }

    public static String currentForegroundPackage() {
        Host h = host;
        if (h == null) return "";
        String pkg = h.getCurrentForegroundPackage();
        return pkg == null ? "" : pkg;
    }

    public static void invalidateCachedSnapshot(int displayId) {
        synchronized (AGENT_UI_LOCK) {
            if (displayId <= 0 || cachedSnapshotDisplayId == displayId) {
                cachedSnapshotId = null;
                cachedSnapshotAtMs = 0L;
                cachedNodes = null;
            }
        }
    }

    public static Bitmap takeScreenshotBitmapSync(int displayId, long timeoutMs) {
        ScreenshotOutcome outcome = takeScreenshotDetailedSync(displayId, timeoutMs, false);
        return outcome != null ? outcome.bitmap : null;
    }

    public static ScreenshotOutcome takeScreenshotDetailedSync(
            int displayId, long timeoutMs, boolean allowCached) {
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (svc == null) {
            return new ScreenshotOutcome(
                    null, false, -1, "accessibility_disabled: 请在手机无障碍设置中启用 Astmora 辅助服务", 0L);
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return new ScreenshotOutcome(
                    null, false, -2, "android_sdk_too_old: 无障碍截屏需要 Android 11 及以上系统", 0L);
        }
        final int targetDisplay = displayId >= 0 ? displayId : Display.DEFAULT_DISPLAY;
        final long effectiveTimeoutMs = Math.max(500L, timeoutMs);

        synchronized (SCREENSHOT_LOCK) {
            long now = SystemClock.elapsedRealtime();
            long sinceLast = lastScreenshotCallElapsedMs > 0L ? (now - lastScreenshotCallElapsedMs) : Long.MAX_VALUE;
            if (sinceLast < MIN_A11Y_SCREENSHOT_INTERVAL_MS) {
                long remaining = MIN_A11Y_SCREENSHOT_INTERVAL_MS - sinceLast;
                if (allowCached) {
                    Bitmap cachedCopy = copyCachedScreenshotLocked(targetDisplay, now);
                    if (cachedCopy != null) {
                        return new ScreenshotOutcome(cachedCopy, true, 0, "", remaining);
                    }
                }
                if (remaining > 0L && remaining <= Math.min(1200L, effectiveTimeoutMs)) {
                    try {
                        Thread.sleep(remaining);
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                        Bitmap cachedCopy = copyCachedScreenshotLocked(targetDisplay, SystemClock.elapsedRealtime());
                        if (cachedCopy != null) {
                            return new ScreenshotOutcome(cachedCopy, true, 0, "", remaining);
                        }
                        return new ScreenshotOutcome(
                                null, false, -3, "screen_capture_interrupted: 截屏等待被中断", remaining);
                    }
                }
            }

            ScreenshotOutcome first = invokeAccessibilityTakeScreenshotLocked(svc, targetDisplay, effectiveTimeoutMs);
            if (first.bitmap != null) {
                return first;
            }
            if (first.errorCode == AccessibilityService.ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT) {
                Bitmap cachedCopy = copyCachedScreenshotLocked(targetDisplay, SystemClock.elapsedRealtime());
                if (cachedCopy != null) {
                    return new ScreenshotOutcome(cachedCopy, true, 0, "", MIN_A11Y_SCREENSHOT_INTERVAL_MS);
                }
                if (!allowCached && effectiveTimeoutMs >= 1400L) {
                    try {
                        Thread.sleep(MIN_A11Y_SCREENSHOT_INTERVAL_MS);
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                        return first;
                    }
                    ScreenshotOutcome retry = invokeAccessibilityTakeScreenshotLocked(
                            svc, targetDisplay, effectiveTimeoutMs);
                    if (retry.bitmap != null) {
                        return retry;
                    }
                    return retry;
                }
            }
            return first;
        }
    }

    private static Bitmap copyCachedScreenshotLocked(int displayId, long nowElapsedMs) {
        if (cachedScreenshotBitmap == null
                || cachedScreenshotBitmap.isRecycled()
                || cachedScreenshotDisplayId != displayId) {
            return null;
        }
        if (cachedScreenshotElapsedMs <= 0L || (nowElapsedMs - cachedScreenshotElapsedMs) > MAX_A11Y_CACHE_AGE_MS) {
            return null;
        }
        try {
            return cachedScreenshotBitmap.copy(Bitmap.Config.ARGB_8888, false);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static ScreenshotOutcome invokeAccessibilityTakeScreenshotLocked(
            AccessibilityService svc, int targetDisplay, long timeoutMs) {
        CountDownLatch latch = new CountDownLatch(1);
        AtomicReference<Bitmap> holder = new AtomicReference<>(null);
        AtomicInteger errHolder = new AtomicInteger(0);
        lastScreenshotCallElapsedMs = SystemClock.elapsedRealtime();
        try {
            svc.takeScreenshot(
                    targetDisplay,
                    svc.getMainExecutor(),
                    new AccessibilityService.TakeScreenshotCallback() {
                        @Override
                        public void onSuccess(AccessibilityService.ScreenshotResult screenshot) {
                            try (HardwareBuffer hb = screenshot.getHardwareBuffer()) {
                                Bitmap hw = Bitmap.wrapHardwareBuffer(hb, screenshot.getColorSpace());
                                if (hw != null) {
                                    holder.set(hw.copy(Bitmap.Config.ARGB_8888, false));
                                    hw.recycle();
                                } else {
                                    errHolder.set(-4);
                                }
                            } catch (Throwable ignored) {
                                errHolder.set(-4);
                            } finally {
                                latch.countDown();
                            }
                        }

                        @Override
                        public void onFailure(int errorCode) {
                            errHolder.set(errorCode);
                            latch.countDown();
                        }
                    });
            boolean done = latch.await(timeoutMs, TimeUnit.MILLISECONDS);
            lastScreenshotCallElapsedMs = SystemClock.elapsedRealtime();
            if (!done) {
                return new ScreenshotOutcome(
                        null, false, -3, "screen_capture_timeout: 无障碍截屏超时", 0L);
            }
        } catch (Throwable t) {
            lastScreenshotCallElapsedMs = SystemClock.elapsedRealtime();
            return new ScreenshotOutcome(
                    null,
                    false,
                    -4,
                    "screen_capture_exception: " + (t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName()),
                    0L);
        }

        Bitmap fresh = holder.get();
        if (fresh != null) {
            if (targetDisplay == Display.DEFAULT_DISPLAY) {
                try {
                    Bitmap cacheCopy = fresh.copy(Bitmap.Config.ARGB_8888, false);
                    if (cacheCopy != null) {
                        if (cachedScreenshotBitmap != null && !cachedScreenshotBitmap.isRecycled()) {
                            cachedScreenshotBitmap.recycle();
                        }
                        cachedScreenshotBitmap = cacheCopy;
                        cachedScreenshotDisplayId = targetDisplay;
                        cachedScreenshotElapsedMs = SystemClock.elapsedRealtime();
                    }
                } catch (Throwable ignored) {
                }
            }
            return new ScreenshotOutcome(fresh, false, 0, "", 0L);
        }
        int errCode = errHolder.get();
        return new ScreenshotOutcome(
                null,
                false,
                errCode,
                describeScreenshotFailure(errCode, targetDisplay),
                errCode == AccessibilityService.ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT
                        ? MIN_A11Y_SCREENSHOT_INTERVAL_MS
                        : 0L);
    }

    private static String describeScreenshotFailure(int errorCode, int displayId) {
        switch (errorCode) {
            case AccessibilityService.ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT:
                return "screen_capture_rate_limited: 系统限制无障碍截屏频率（1帧/秒）";
            case AccessibilityService.ERROR_TAKE_SCREENSHOT_NO_ACCESSIBILITY_ACCESS:
                return "accessibility_no_screenshot_permission: 无障碍服务未授予截屏权限";
            case AccessibilityService.ERROR_TAKE_SCREENSHOT_INVALID_DISPLAY:
                return "screen_capture_invalid_display: 目标屏幕 displayId=" + displayId + " 不可用";
            case AccessibilityService.ERROR_TAKE_SCREENSHOT_INVALID_WINDOW:
                return "screen_capture_invalid_window: 当前窗口不可截取";
            case 6: // AccessibilityService.ERROR_TAKE_SCREENSHOT_SECURE_WINDOW (API 34+)
                return "screen_capture_secure: 当前页面受系统隐私保护（FLAG_SECURE），无障碍无法截屏";
            case AccessibilityService.ERROR_TAKE_SCREENSHOT_INTERNAL_ERROR:
                return "screen_capture_internal_error: 系统截屏失败（可能处于锁屏或息屏状态）";
            default:
                return "screen_capture_failed: 无法截取 displayId=" + displayId + " 画面 (code=" + errorCode + ")";
        }
    }

    public static JSONObject snapshotDisplaySync(int displayId, int limit) throws Exception {
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (svc == null) {
            return agentErr("accessibility_disabled");
        }
        synchronized (AGENT_UI_LOCK) {
            int safeDisplay = Math.max(Display.DEFAULT_DISPLAY, displayId);
            int safeLimit = Math.max(10, Math.min(300, limit));
            AccessibilityNodeInfo root = null;
            for (int attempt = 0; attempt < 6; attempt++) {
                root = resolveRootForDisplay(svc, safeDisplay);
                if (usableRoot(root)) {
                    break;
                }
                try {
                    Thread.sleep(90L);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                    break;
                }
            }
            return collectTreeForDisplay(root, safeDisplay, safeLimit);
        }
    }

    public static JSONObject performAgentActionSync(
            JSONObject args, boolean shellPrivileged, ShellRpcInvoker shellInvoker) throws Exception {
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (svc == null) {
            return agentErr("accessibility_disabled");
        }
        synchronized (AGENT_UI_LOCK) {
            return executeSingleAgentAction(h, svc, args, shellPrivileged, shellInvoker);
        }
    }

    public static JSONObject performAgentStepsSync(
            JSONObject args, boolean shellPrivileged, ShellRpcInvoker shellInvoker) throws Exception {
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (svc == null) {
            return agentErr("accessibility_disabled");
        }
        JSONArray steps = args == null ? null : args.optJSONArray("steps");
        if (steps == null || steps.length() == 0 || steps.length() > 10) {
            return agentErr("ui_steps_invalid: steps 需为 1..10 步的 JSON 数组");
        }
        int defaultDisplay = Math.max(
                Display.DEFAULT_DISPLAY,
                args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)));
        synchronized (AGENT_UI_LOCK) {
            JSONArray results = new JSONArray();
            String stopped = "completed";
            for (int i = 0; i < steps.length(); i++) {
                JSONObject step = steps.optJSONObject(i);
                if (step == null) {
                    stopped = "ui_steps_invalid";
                    break;
                }
                JSONObject copy = new JSONObject(step.toString());
                if (!copy.has("displayId") && !copy.has("display_id") && defaultDisplay > 0) {
                    copy.put("displayId", defaultDisplay);
                }
                JSONObject res = executeSingleAgentAction(h, svc, copy, shellPrivileged, shellInvoker);
                JSONObject rec = new JSONObject();
                rec.put("index", i);
                rec.put("ok", res.optBoolean("ok", false));
                rec.put("operation", copy.optString("operation", copy.optString("action", "")));
                if (res.has("effect")) rec.put("effect", res.optString("effect"));
                if (res.has("error")) rec.put("error", res.optString("error"));
                results.put(rec);
                if (!res.optBoolean("ok", false)) {
                    stopped = res.optString("error", "ui_action_failed");
                    break;
                }
            }
            JSONObject out = new JSONObject();
            out.put("ok", "completed".equals(stopped));
            out.put("executed", results.length());
            out.put("stopped", stopped);
            out.put("steps", results);
            out.put("displayId", defaultDisplay);
            AccessibilityNodeInfo finalRoot = resolveRootForDisplay(svc, defaultDisplay);
            if (usableRoot(finalRoot)) {
                JSONObject snap = collectTreeForDisplay(finalRoot, defaultDisplay, 120);
                out.put("snapshotId", snap.optString("snapshotId", ""));
                out.put("foregroundPackage", snap.optString("foregroundPackage", ""));
                out.put("nodeCount", snap.optInt("nodeCount", 0));
                out.put("targets", snap.optJSONArray("targets"));
            }
            return out;
        }
    }

    private static JSONObject executeSingleAgentAction(
            Host h,
            AccessibilityService svc,
            JSONObject args,
            boolean shellPrivileged,
            ShellRpcInvoker shellInvoker) throws Exception {
        if (args == null) {
            return agentErr("ui_action_invalid");
        }
        int displayId = Math.max(
                Display.DEFAULT_DISPLAY,
                args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)));
        String opRaw = args.optString("operation", args.optString("action", "")).trim();
        if (opRaw.isEmpty()) {
            return agentErr("ui_action_invalid: 缺少 operation");
        }
        String op = opRaw.toLowerCase(Locale.ROOT);
        if ("key".equals(op)) {
            String keyName = args.optString("key", "").trim().toLowerCase(Locale.ROOT);
            if (keyName.isEmpty()) {
                return agentErr("ui_action_invalid: 缺少按键名 key");
            }
            op = keyName;
        }
        String target = args.optString("target", "").trim();
        String text = args.optString("text", "");
        boolean confirmSensitive = args.optBoolean("confirmSensitive", false);

        AccessibilityNodeInfo beforeRoot = resolveRootForDisplay(svc, displayId);
        String beforeSig = treeSignature(beforeRoot);

        // 全局系统按键 / 导航键
        if (isGlobalOrKeyOp(op)) {
            AgentGestureOverlay.showKey(svc, displayId, "AI 按键：" + op);
            if ("home".equals(op)
                    && displayId == Display.DEFAULT_DISPLAY
                    && ai.astmora.workbench.launcher.AstmoraLauncherController.launchHomeIfPreferred(svc)) {
                return finishActionAndObserve(svc, displayId, op, target, beforeSig, "astmora_home_launcher");
            }
            if (shellPrivileged && shellInvoker != null) {
                JSONObject shellArgs = new JSONObject();
                shellArgs.put("operation", op);
                shellArgs.put("displayId", displayId);
                JSONObject shellRes = shellInvoker.invoke(
                        new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                if (shellRes != null && shellRes.optBoolean("ok", false)) {
                    return finishActionAndObserve(svc, displayId, op, target, beforeSig, "shell_input_manager");
                }
            }
            boolean ok = performAccessibilityGlobalKey(svc, op);
            if (!ok) {
                return agentErr("ui_action_failed: 无法执行按键 " + op);
            }
            return finishActionAndObserve(svc, displayId, op, target, beforeSig, "accessibility_global");
        }

        // 坐标点击 / 长按
        if (("tap".equals(op) || "click".equals(op) || "long_press".equals(op) || "longtap".equals(op))
                && args.has("x") && args.has("y")) {
            int x = args.optInt("x", -1);
            int y = args.optInt("y", -1);
            if (x < 0 || y < 0) {
                return agentErr("ui_action_invalid: 非法坐标");
            }
            boolean longPress = "long_press".equals(op) || "longtap".equals(op) || args.optBoolean("longPress", false);
            if (!confirmSensitive && containsSensitivePrompt(beforeRoot)) {
                return sensitiveBlocked("检测到密码/生物识别界面，请用户接管确认");
            }
            int[] phys = queryPhysicalSize(svc);
            AgentGestureOverlay.showTap(
                    svc, displayId, x, y, null, phys[0], phys[1], longPress ? "AI 长按" : "AI 点击", longPress);
            if (shellPrivileged && shellInvoker != null) {
                JSONObject shellArgs = new JSONObject();
                shellArgs.put("operation", longPress ? "long_press" : "tap");
                shellArgs.put("x", x);
                shellArgs.put("y", y);
                shellArgs.put("displayId", displayId);
                JSONObject shellRes = shellInvoker.invoke(
                        new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                if (shellRes != null && shellRes.optBoolean("ok", false)) {
                    return finishActionAndObserve(svc, displayId, op, target, beforeSig, "shell_input_manager");
                }
            }
            if (displayId > Display.DEFAULT_DISPLAY) {
                return agentErr("virtual_display_input_requires_shell");
            }
            h.performTap(x, y, longPress ? 550 : 60);
            return finishActionAndObserve(svc, displayId, op, target, beforeSig, "accessibility_gesture");
        }

        // 滑动 / 方向滚动
        if ("swipe".equals(op) || "scroll".equals(op)) {
            if (shellPrivileged && shellInvoker != null) {
                JSONObject shellArgs = new JSONObject(args.toString());
                shellArgs.put("operation", op);
                shellArgs.put("displayId", displayId);
                JSONObject shellRes = shellInvoker.invoke(
                        new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                if (shellRes != null && shellRes.optBoolean("ok", false)) {
                    return finishActionAndObserve(svc, displayId, op, target, beforeSig, "shell_input_manager");
                }
            }
            if (displayId > Display.DEFAULT_DISPLAY) {
                return agentErr("virtual_display_input_requires_shell");
            }
            if ("swipe".equals(op)) {
                int x1 = args.optInt("x1", args.optInt("x", -1));
                int y1 = args.optInt("y1", args.optInt("y", -1));
                int x2 = args.optInt("x2", -1);
                int y2 = args.optInt("y2", -1);
                int dur = args.optInt("durationMs", args.optInt("duration_ms", 280));
                if (x1 < 0 || y1 < 0 || x2 < 0 || y2 < 0) {
                    return agentErr("ui_action_invalid: swipe 缺少坐标");
                }
                h.performSwipe(x1, y1, x2, y2, dur);
            } else {
                int[] phys = queryPhysicalSize(svc);
                int pw = Math.max(320, phys[0]);
                int ph = Math.max(480, phys[1]);
                String dir = args.optString("direction", "down").trim().toLowerCase(Locale.ROOT);
                if ("up".equals(dir)) {
                    h.performSwipe(pw / 2, (int) (ph * 0.28f), pw / 2, (int) (ph * 0.74f), 300);
                } else if ("left".equals(dir)) {
                    h.performSwipe((int) (pw * 0.80f), ph / 2, (int) (pw * 0.20f), ph / 2, 260);
                } else if ("right".equals(dir)) {
                    h.performSwipe((int) (pw * 0.20f), ph / 2, (int) (pw * 0.80f), ph / 2, 260);
                } else {
                    h.performSwipe(pw / 2, (int) (ph * 0.74f), pw / 2, (int) (ph * 0.28f), 300);
                }
            }
            return finishActionAndObserve(svc, displayId, op, target, beforeSig, "accessibility_gesture");
        }

        // 输入文本（type / setText / clearText）
        // fb_dfc14c7373a6：type 必须先命中可编辑节点（坐标命中测试优先，其次点按聚焦后的
        // FOCUS_INPUT），严禁在未确认 editable 焦点前落入 BFS 树序兜底——否则 Chrome 地址栏
        // EditText（浅层）必然先于 WebView 深层输入框命中，文字被拼进地址栏。
        if ("type".equals(op) || "settext".equals(op) || "cleartext".equals(op)) {
            String value = "cleartext".equals(op) ? "" : text;
            boolean clear = args.optBoolean("clear", "settext".equals(op) || "cleartext".equals(op));
            boolean submit = args.optBoolean("submit", false);
            AccessibilityNodeInfo node = null;
            if (!target.isEmpty()) {
                node = resolveNodeTarget(target, displayId);
            }
            int optX = args.optInt("x", -1);
            int optY = args.optInt("y", -1);
            if (node == null) {
                // 路径1：命中测试——visible editable 节点 boundsInScreen 包含 (x,y)
                if (optX >= 0 && optY >= 0) {
                    node = findEditableNodeAt(beforeRoot, optX, optY);
                }
                if (node == null && optX >= 0 && optY >= 0) {
                    // 路径2：点按聚焦——在 (x,y) 处 dispatchAccessibilityGesture tap，
                    // 等待 ~400ms 让窗口/WebView 建立输入焦点，再取 FOCUS_INPUT。
                    if (!confirmSensitive && containsSensitivePrompt(beforeRoot)) {
                        return sensitiveBlocked("检测到密码/生物识别界面，请用户接管确认");
                    }
                    try {
                        dispatchGestureTap(svc, displayId, optX, optY, 60);
                    } catch (Throwable t) {
                        return agentErr("focus_tap_failed: 聚焦点按失败 " + t);
                    }
                    long deadline = SystemClock.uptimeMillis() + 400L;
                    while (SystemClock.uptimeMillis() < deadline) {
                        Thread.sleep(50L);
                        AccessibilityNodeInfo focusTry = svc.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
                        if (focusTry != null && focusTry.isEditable()) {
                            node = focusTry;
                            break;
                        }
                    }
                    if (node == null) {
                        // 路径3：仅认 FOCUS_INPUT 已聚焦的 editable（不再是任意树序首个）
                        AccessibilityNodeInfo focused = svc.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
                        if (focused != null && focused.isEditable()) {
                            node = focused;
                        }
                    }
                }
                if (node == null && (optX < 0 || optY < 0)) {
                    // 路径4：无坐标场景的旧语义——FOCUS_INPUT 优先，其次 BFS 树序首个
                    node = findEditableNode(svc, beforeRoot);
                }
            }
            if (node != null) {
                if (!confirmSensitive && passwordField(node)) {
                    return sensitiveBlocked("目标为密码输入框，需用户接管输入");
                }
                boolean filled = fillEditableNode(svc, node, value, clear);
                if (filled) {
                    // fb_dfc14c7373a6：落字回读——ACTION_SET_TEXT 成功 ≠ 界面真的收到文本。
                    String readBack = readBackNodeText(node);
                    String expect = expectedFilledText(readBack, value, clear);
                    if (readBack == null || !readBack.contains(expect)) {
                        return agentErr("fill_verify_failed: 输入落字校验失败（期望包含 "
                                + clip64(expect) + "，实际 " + (readBack == null ? "null" : clip64(readBack))
                                + "）");
                    }
                    if (submit) {
                        boolean submitted = false;
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                            submitted = node.performAction(
                                    AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.getId());
                        }
                        if (!submitted && shellPrivileged && shellInvoker != null) {
                            shellInvoker.invoke(new JSONObject()
                                    .put("cmd", "shell.input")
                                    .put("arguments", new JSONObject()
                                            .put("operation", "enter")
                                            .put("displayId", displayId)));
                        }
                    }
                    JSONObject typed = finishActionAndObserve(svc, displayId, op, target, beforeSig, "accessibility_node");
                    typed.put("focus_hit", true);
                    typed.put("filled_text", clip64(readBack));
                    return typed;
                }
                return agentErr("fill_not_applied: 可编辑控件已命中但文本未落（set_text/paste 均失败）");
            }
            // fb_dfc14c7373a6：node == null 且坐标在案 → 显式报错，不再坠入 shell 剪贴板兜底
            if (optX < 0 && optY < 0 && shellPrivileged && shellInvoker != null) {
                JSONObject shellArgs = new JSONObject();
                shellArgs.put("operation", "type");
                shellArgs.put("text", value);
                shellArgs.put("clear", clear);
                shellArgs.put("submit", submit);
                shellArgs.put("displayId", displayId);
                JSONObject shellRes = shellInvoker.invoke(
                        new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                if (shellRes != null && shellRes.optBoolean("ok", false)) {
                    JSONObject pasted = finishActionAndObserve(svc, displayId, op, target, beforeSig, "shell_clipboard_paste");
                    pasted.put("focus_hit", false);
                    pasted.put("filled_text", clip64(value));
                    return pasted;
                }
            }
            if (optX >= 0 && optY >= 0) {
                return agentErr("focus_not_hit: 输入焦点未命中可编辑文本域（坐标/目标未落在输入框）");
            }
            return agentErr("ui_node_missing: 未找到可输入控件");
        }

        // 语义点击 / 长按 / 节点滚动
        AccessibilityNodeInfo node = null;
        if (!target.isEmpty()) {
            node = resolveNodeTarget(target, displayId);
        }
        if (node == null && !text.trim().isEmpty()) {
            TextMatch hit = resolveNodeByText(beforeRoot, text.trim());
            if (hit.error != null) {
                return agentErr(hit.error);
            }
            node = hit.node;
        }
        if (node == null) {
            return agentErr("ui_node_missing: 未找到目标控件（请先执行 ui.snapshot / ui.screen 刷新）");
        }
        String label = controlLabel(node);
        if (!confirmSensitive) {
            if (containsSensitivePrompt(beforeRoot)) {
                return sensitiveBlocked("当前界面包含密码或生物识别验证，请用户人工接管");
            }
            if (!label.isEmpty() && label.length() <= 24 && PAY_CONFIRM.matcher(label).matches()) {
                return sensitiveBlocked("拦截高风险支付确认按钮: " + label);
            }
        }

        Rect nodeBounds = new Rect();
        node.getBoundsInScreen(nodeBounds);
        int[] physNode = queryPhysicalSize(svc);
        boolean longPressPreview = "longtap".equals(op) || "long_press".equals(op) || args.optBoolean("longPress", false);
        AgentGestureOverlay.showTap(
                svc,
                displayId,
                nodeBounds.centerX(),
                nodeBounds.centerY(),
                nodeBounds,
                physNode[0],
                physNode[1],
                label.isEmpty() ? (longPressPreview ? "AI 长按" : "AI 点击") : ("AI 点击「" + label + "」"),
                longPressPreview);
        boolean ok;
        String method = "accessibility_node";
        if ("scrollforward".equals(op)) {
            ok = node.performAction(AccessibilityNodeInfo.ACTION_SCROLL_FORWARD);
        } else if ("scrollbackward".equals(op)) {
            ok = node.performAction(AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD);
        } else {
            boolean longPress = "longtap".equals(op) || "long_press".equals(op) || args.optBoolean("longPress", false);
            ok = node.performAction(longPress
                    ? AccessibilityNodeInfo.ACTION_LONG_CLICK
                    : AccessibilityNodeInfo.ACTION_CLICK);
            // ColorOS / HyperOS 部分自定义控件 ACTION_CLICK 返回 true 但不触发焦点变更，120ms 后未变则回退真触控
            if (ok && !longPress && !nodeBounds.isEmpty() && !node.isCheckable()
                    && shellPrivileged && shellInvoker != null) {
                try {
                    Thread.sleep(120L);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                }
                AccessibilityNodeInfo probeRoot = resolveRootForDisplay(svc, displayId);
                String probeSig = treeSignature(probeRoot);
                if (probeSig.equals(beforeSig) && !beforeSig.isEmpty()) {
                    JSONObject shellArgs = new JSONObject();
                    shellArgs.put("operation", "tap");
                    shellArgs.put("x", nodeBounds.centerX());
                    shellArgs.put("y", nodeBounds.centerY());
                    shellArgs.put("displayId", displayId);
                    JSONObject sr = shellInvoker.invoke(
                            new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                    if (sr != null && sr.optBoolean("ok", false)) {
                        method = "shell_input_fallback";
                    }
                }
            }
            if (!ok && !nodeBounds.isEmpty()) {
                if (shellPrivileged && shellInvoker != null) {
                    JSONObject shellArgs = new JSONObject();
                    shellArgs.put("operation", longPress ? "long_press" : "tap");
                    shellArgs.put("x", nodeBounds.centerX());
                    shellArgs.put("y", nodeBounds.centerY());
                    shellArgs.put("displayId", displayId);
                    JSONObject sr = shellInvoker.invoke(
                            new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                    if (sr != null && sr.optBoolean("ok", false)) {
                        ok = true;
                        method = "shell_input_manager";
                    }
                } else if (displayId == Display.DEFAULT_DISPLAY) {
                    h.performTap(nodeBounds.centerX(), nodeBounds.centerY(), longPress ? 550 : 60);
                    ok = true;
                    method = "accessibility_gesture";
                }
            }
        }
        if (!ok) {
            return agentErr("ui_action_failed");
        }
        return finishActionAndObserve(svc, displayId, op, target, beforeSig, method);
    }

    private static int[] queryPhysicalSize(AccessibilityService svc) {
        try {
            WindowManager wm = (WindowManager) svc.getSystemService(Context.WINDOW_SERVICE);
            if (wm != null) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    Rect b = wm.getMaximumWindowMetrics().getBounds();
                    if (b.width() > 0 && b.height() > 0) {
                        return new int[] { b.width(), b.height() };
                    }
                }
                DisplayMetrics dm = new DisplayMetrics();
                @SuppressWarnings("deprecation")
                Display d = wm.getDefaultDisplay();
                if (d != null) {
                    d.getRealMetrics(dm);
                    if (dm.widthPixels > 0 && dm.heightPixels > 0) {
                        return new int[] { dm.widthPixels, dm.heightPixels };
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        DisplayMetrics res = svc.getResources().getDisplayMetrics();
        return new int[] { Math.max(720, res.widthPixels), Math.max(1280, res.heightPixels) };
    }

    private static JSONObject finishActionAndObserve(
            AccessibilityService svc,
            int displayId,
            String op,
            String target,
            String beforeSig,
            String method) throws Exception {
        String effect = "settled";
        AccessibilityNodeInfo afterRoot = null;
        final long[] pollDelaysMs = { 40L, 55L, 70L, 85L };
        for (int poll = 0; poll < pollDelaysMs.length; poll++) {
            try {
                Thread.sleep(pollDelaysMs[poll]);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
                break;
            }
            afterRoot = resolveRootForDisplay(svc, displayId);
            String sig = treeSignature(afterRoot);
            if (!sig.equals(beforeSig) && !sig.isEmpty()) {
                effect = "changed";
                break;
            }
            if (poll == pollDelaysMs.length - 1) {
                effect = sig.isEmpty() ? "tree_blind" : "no_effect";
            }
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("operation", op);
        if (target != null && !target.isEmpty()) {
            out.put("target", target);
        }
        out.put("displayId", displayId);
        out.put("method", method);
        // fb_5da02119ef5d A: `effect` is an AUXILIARY REFERENCE signal derived from the
        // accessibility-tree signature diff, NOT a success oracle. Tree-blind views
        // (Canvas/WebView/游戏) repaint the screen without touching the tree, so
        // `no_effect` does not mean "nothing happened" and `changed` does not mean
        // "the intended action happened". Success verification should cross-check the
        // status readback fields below (foregroundPackage / nodeCount / snapshotId).
        out.put("effect", effect);
        out.put("effect_semantics", "auxiliary_reference_only");
        if (usableRoot(afterRoot)) {
            JSONObject snap = collectTreeForDisplay(afterRoot, displayId, 120);
            out.put("snapshotId", snap.optString("snapshotId", ""));
            out.put("foregroundPackage", snap.optString("foregroundPackage", ""));
            out.put("nodeCount", snap.optInt("nodeCount", 0));
            out.put("targetCount", snap.optInt("targetCount", 0));
        } else {
            out.put("foregroundPackage",
                    displayId == Display.DEFAULT_DISPLAY ? currentForegroundPackage() : "");
        }
        return out;
    }

    private static AccessibilityNodeInfo resolveRootForDisplay(AccessibilityService svc, int displayId) {
        if (displayId > Display.DEFAULT_DISPLAY) {
            List<AccessibilityWindowInfo> windows;
            if (Build.VERSION.SDK_INT >= 33) {
                SparseArray<List<AccessibilityWindowInfo>> byDisplay = svc.getWindowsOnAllDisplays();
                windows = byDisplay == null ? Collections.emptyList() : byDisplay.get(displayId);
            } else {
                windows = svc.getWindows();
            }
            if (windows == null) {
                return null;
            }
            AccessibilityNodeInfo best = null;
            long bestScore = Long.MIN_VALUE;
            for (AccessibilityWindowInfo w : windows) {
                if (w == null) continue;
                if (Build.VERSION.SDK_INT >= 30 && w.getDisplayId() != displayId) continue;
                if (w.getType() == AccessibilityWindowInfo.TYPE_INPUT_METHOD) continue;
                AccessibilityNodeInfo r = w.getRoot();
                if (r == null) continue;
                Rect wb = new Rect();
                r.getBoundsInScreen(wb);
                long area = Math.max(0L, (long) wb.width() * (long) wb.height());
                long score = area;
                if (w.getType() == AccessibilityWindowInfo.TYPE_APPLICATION) score += 500_000L;
                if (w.isFocused()) score += 100_000L;
                if (w.isActive()) score += 50_000L;
                if (usableRoot(r) && wb.width() >= 100 && wb.height() >= 100) score += 1_000_000L;
                score += Math.min(safeChildCount(r), 50) * 1000L;
                if (score > bestScore) {
                    bestScore = score;
                    best = r;
                }
            }
            return best;
        }

        AccessibilityNodeInfo active = svc.getRootInActiveWindow();
        if (usableRoot(active)) {
            return active;
        }
        AccessibilityNodeInfo selected = active;
        int bestScore = usableRoot(selected) ? 1 : 0;
        List<AccessibilityWindowInfo> windows = allWindows(svc);
        for (AccessibilityWindowInfo w : windows) {
            if (w == null) continue;
            if (Build.VERSION.SDK_INT >= 30 && w.getDisplayId() != Display.DEFAULT_DISPLAY) continue;
            AccessibilityNodeInfo c = w.getRoot();
            if (!usableRoot(c)) continue;
            int score = 1 + (w.isFocused() ? 3 : 0) + (w.isActive() ? 2 : 0)
                    + (w.getType() == AccessibilityWindowInfo.TYPE_APPLICATION ? 2 : 0);
            if (score > bestScore) {
                bestScore = score;
                selected = c;
            }
        }
        return selected;
    }

    private static List<AccessibilityWindowInfo> allWindows(AccessibilityService svc) {
        List<AccessibilityWindowInfo> out = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 33) {
            SparseArray<List<AccessibilityWindowInfo>> byDisplay = svc.getWindowsOnAllDisplays();
            if (byDisplay != null) {
                for (int i = 0; i < byDisplay.size(); i++) {
                    List<AccessibilityWindowInfo> list = byDisplay.valueAt(i);
                    if (list != null) out.addAll(list);
                }
            }
        } else {
            List<AccessibilityWindowInfo> list = svc.getWindows();
            if (list != null) out.addAll(list);
        }
        return out;
    }

    private static JSONObject collectTreeForDisplay(
            AccessibilityNodeInfo root, int displayId, int limit) throws Exception {
        snapshotSeq++;
        String snapId = "ui-" + snapshotSeq;
        ArrayList<AccessibilityNodeInfo> nodes = new ArrayList<>();
        JSONArray nodesArr = new JSONArray();
        JSONArray targetsArr = new JSONArray();

        String pkg = "";
        if (root != null) {
            CharSequence p = root.getPackageName();
            pkg = p == null ? "" : p.toString();
            ArrayDeque<AccessibilityNodeInfo> q = new ArrayDeque<>();
            q.add(root);
            int maxVisit = Math.min(360, Math.max(limit * 3, 220));
            long deadlineMs = SystemClock.uptimeMillis() + 550L;
            int visited = 0;
            while (!q.isEmpty() && visited < maxVisit && nodes.size() < limit) {
                if ((visited & 15) == 15 && SystemClock.uptimeMillis() >= deadlineMs) {
                    break;
                }
                AccessibilityNodeInfo node = q.poll();
                if (node == null) continue;
                visited++;

                int cc = safeChildCount(node);
                boolean visible = node.isVisibleToUser();
                boolean actionable = node.isClickable() || node.isLongClickable()
                        || node.isEditable() || node.isScrollable() || node.isCheckable();
                String label = nodeLabel(node);

                if (cc > 0 && (visible || actionable || visited < 40)) {
                    for (int c = 0; c < cc; c++) {
                        AccessibilityNodeInfo child = safeChildAt(node, c);
                        if (child != null) q.add(child);
                    }
                }

                if (!visible && !actionable && label.isEmpty()) {
                    continue;
                }
                if (!actionable && label.isEmpty() && cc > 0) {
                    continue;
                }
                Rect b = new Rect();
                node.getBoundsInScreen(b);
                if (b.isEmpty() && !actionable && label.isEmpty()) {
                    continue;
                }

                int idx = nodes.size();
                nodes.add(node);
                String ref = snapId + "-n" + idx;

                JSONObject nv = new JSONObject();
                nv.put("id", ref);
                nv.put("shortId", "n" + idx);
                nv.put("class", node.getClassName() == null ? "" : node.getClassName().toString());
                nv.put("text", shortText(node.getText()));
                nv.put("description", shortText(node.getContentDescription()));
                nv.put("hint", Build.VERSION.SDK_INT >= 26 ? shortText(node.getHintText()) : "");
                nv.put("resourceId", node.getViewIdResourceName() == null ? "" : node.getViewIdResourceName());
                nv.put("bounds", boundsObj(b));
                nv.put("clickable", node.isClickable());
                nv.put("editable", node.isEditable());
                nv.put("scrollable", node.isScrollable());
                nv.put("enabled", node.isEnabled());
                nv.put("visible", visible);
                nodesArr.put(nv);

                if (visible && !b.isEmpty() && (actionable || !label.isEmpty())
                        && targetsArr.length() < 120) {
                    JSONObject tv = new JSONObject();
                    tv.put("target", ref);
                    tv.put("shortId", "n" + idx);
                    tv.put("text", label);
                    tv.put("bounds", boundsObj(b));
                    JSONObject center = new JSONObject();
                    center.put("x", b.centerX());
                    center.put("y", b.centerY());
                    tv.put("center", center);
                    tv.put("clickable", node.isClickable());
                    tv.put("editable", node.isEditable());
                    tv.put("scrollable", node.isScrollable());
                    targetsArr.put(tv);
                }
            }
        }

        cachedNodes = nodes;
        cachedSnapshotId = snapId;
        cachedSnapshotDisplayId = displayId;
        cachedSnapshotAtMs = System.currentTimeMillis();

        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("snapshotId", snapId);
        out.put("displayId", displayId);
        out.put("package", pkg);
        out.put("foregroundPackage",
                pkg.isEmpty() && displayId == Display.DEFAULT_DISPLAY ? currentForegroundPackage() : pkg);
        out.put("nodeCount", nodes.size());
        out.put("targetCount", targetsArr.length());
        out.put("targets", targetsArr);
        out.put("nodes", nodesArr);
        return out;
    }

    private static AccessibilityNodeInfo resolveNodeTarget(String target, int displayId) {
        if (cachedNodes == null || cachedSnapshotId == null
                || (System.currentTimeMillis() - cachedSnapshotAtMs) > 45_000L
                || cachedSnapshotDisplayId != displayId) {
            return null;
        }
        int idx = -1;
        String fullPrefix = cachedSnapshotId + "-n";
        if (target.startsWith(fullPrefix)) {
            idx = parseIndex(target.substring(fullPrefix.length()));
        } else if (target.startsWith("n") && target.length() > 1) {
            idx = parseIndex(target.substring(1));
        } else {
            int dash = target.lastIndexOf("-n");
            if (dash >= 0) {
                idx = parseIndex(target.substring(dash + 2));
            }
        }
        if (idx >= 0 && idx < cachedNodes.size()) {
            AccessibilityNodeInfo node = cachedNodes.get(idx);
            if (node != null) {
                try {
                    node.refresh();
                } catch (Throwable ignored) {
                }
                return node;
            }
        }
        return null;
    }

    private static int parseIndex(String s) {
        try {
            return Integer.parseInt(s);
        } catch (NumberFormatException e) {
            return -1;
        }
    }

    private static AccessibilityNodeInfo findEditableNode(
            AccessibilityService svc, AccessibilityNodeInfo root) {
        AccessibilityNodeInfo focused = svc.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (focused != null && focused.isEditable()) {
            return focused;
        }
        if (root == null) return null;
        ArrayDeque<AccessibilityNodeInfo> q = new ArrayDeque<>();
        q.add(root);
        int seen = 0;
        while (!q.isEmpty() && seen < 200) {
            AccessibilityNodeInfo n = q.poll();
            if (n == null) continue;
            seen++;
            if (n.isEditable() && n.isVisibleToUser()) {
                return n;
            }
            int cc = safeChildCount(n);
            for (int c = 0; c < cc; c++) {
                AccessibilityNodeInfo ch = safeChildAt(n, c);
                if (ch != null) q.add(ch);
            }
        }
        return null;
    }

    /** fb_dfc14c7373a6: 命中测试——返回 visible 且 editable、boundsInScreen 包含 (x,y) 的节点。 */
    private static AccessibilityNodeInfo findEditableNodeAt(AccessibilityNodeInfo root, int x, int y) {
        if (root == null) return null;
        ArrayDeque<AccessibilityNodeInfo> q = new ArrayDeque<>();
        q.add(root);
        int seen = 0;
        while (!q.isEmpty() && seen < 200) {
            AccessibilityNodeInfo n = q.poll();
            if (n == null) continue;
            seen++;
            if (n.isEditable() && n.isVisibleToUser()) {
                Rect b = new Rect();
                n.getBoundsInScreen(b);
                if (b.contains(x, y)) {
                    return n;
                }
            }
            int cc = safeChildCount(n);
            for (int c = 0; c < cc; c++) {
                AccessibilityNodeInfo ch = safeChildAt(n, c);
                if (ch != null) q.add(ch);
            }
        }
        return null;
    }

    /** fb_dfc14c7373a6: 点按聚焦——对 (x,y) 下发一次无障碍 gesture tap。 */
    private static void dispatchGestureTap(
            AccessibilityService svc, int displayId, int x, int y, long durationMs) {
        int[] phys = queryPhysicalSize(svc);
        AgentGestureOverlay.showTap(
                svc, displayId, x, y, null, phys[0], phys[1], "AI 点击聚焦", false);
        if (Build.VERSION.SDK_INT >= 24) {
            Path p = new Path();
            p.moveTo(x, y);
            GestureDescription.Builder g = new GestureDescription.Builder();
            g.addStroke(new GestureDescription.StrokeDescription(p, 0L, Math.max(40L, durationMs)));
            final boolean[] done = { false };
            boolean dispatched = svc.dispatchGesture(g.build(), new AccessibilityService.GestureResultCallback() {
                @Override public void onCompleted(GestureDescription gestureDescription) {
                    synchronized (done) { done[0] = true; done.notifyAll(); }
                }
                @Override public void onCancelled(GestureDescription gestureDescription) {
                    synchronized (done) { done[0] = true; done.notifyAll(); }
                }
            }, null);
            if (dispatched) {
                synchronized (done) {
                    long deadline = SystemClock.uptimeMillis() + 600L;
                    while (!done[0] && SystemClock.uptimeMillis() < deadline) {
                        try { done.wait(100L); } catch (InterruptedException e) {
                            Thread.currentThread().interrupt();
                            break;
                        }
                    }
                }
            }
        }
    }

    /** fb_dfc14c7373a6: 落字回读——读回目标节点当前 text（refresh 一次取最新值）。 */
    private static String readBackNodeText(AccessibilityNodeInfo node) {
        if (node == null) return null;
        try {
            node.refresh();
        } catch (Throwable ignored) {
        }
        CharSequence t = node.getText();
        return t == null ? "" : t.toString();
    }

    /** fb_dfc14c7373a6（纯静态，供 JUnit 复用同语义）: 期望落字文本。 */
    public static String expectedFilledText(String before, String value, boolean clear) {
        return value == null ? "" : value;
    }

    /** fb_dfc14c7373a6（纯静态，供 JUnit 复用同语义）: boundsRect 是否包含坐标点。 */
    public static boolean rectContains(int l, int t, int r, int b, int x, int y) {
        return x >= l && x <= r && y >= t && y <= b;
    }

    /** fb_dfc14c7373a6（纯静态，供 JUnit 复用同语义）: filled_text 摘要裁剪到 ≤64 字符。 */
    public static String clip64(String s) {
        if (s == null) return "";
        return s.length() <= 64 ? s : s.substring(0, 61) + "…";
    }

    private static boolean fillEditableNode(
            AccessibilityService svc, AccessibilityNodeInfo node, String value, boolean clear) {
        node.performAction(AccessibilityNodeInfo.ACTION_FOCUS);
        String nextText = value;
        if (!clear) {
            CharSequence cur = node.isShowingHintText() ? "" : node.getText();
            if (cur != null && cur.length() > 0) {
                nextText = cur.toString() + value;
            }
        }
        Bundle args = new Bundle();
        args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, nextText);
        if (node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)) {
            return true;
        }
        try {
            ClipboardManager cm = (ClipboardManager) svc.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) {
                cm.setPrimaryClip(ClipData.newPlainText("Astmora", nextText));
                return node.performAction(AccessibilityNodeInfo.ACTION_PASTE);
            }
        } catch (Throwable ignored) {
        }
        return false;
    }

    /**
     * 人类远控低延迟直通无障碍手势/按键/文本输入（无 AI 气泡、无 320ms 树观察等待、无 AI 敏感页拦截）。
     */
    private static final RealtimeTouchTracker REALTIME_TOUCH = new RealtimeTouchTracker();

    /**
     * Real-time continuous touch injection over AccessibilityService (`StrokeDescription.continueStroke`,
     * Android 8+ / API 26+). Unlike buffered `touch_up`-only swipe synthesis, this chains live
     * 16ms `willContinue = true` stroke segments as mouse moves arrive so dragging & scrolling on
     * non-Root phones track the cursor smoothly in real time with natural inertial fling on release.
     */
    private static final class RealtimeTouchTracker {
        private static final long INITIAL_HOLD_MS = 12L;
        private static final long MIN_MOVE_SEG_MS = 10L;
        private static final long MAX_MOVE_SEG_MS = 22L;
        private static final long IDLE_HOLD_MS = 20L;
        private static final long FINAL_TAP_UP_MS = 8L;
        private static final long FINAL_DRAG_UP_MS = 12L;
        private static final long MAX_SESSION_MS = 10_000L;

        private final Object lock = new Object();
        private HandlerThread callbackThread;
        private Handler callbackHandler;
        private boolean active = false;
        private boolean dispatching = false;
        private boolean pendingUp = false;
        private long sessionStartMs = 0L;
        private long lastStepAtMs = 0L;
        private int strokeX = 0;
        private int strokeY = 0;
        private int latestX = 0;
        private int latestY = 0;
        private int upX = 0;
        private int upY = 0;
        private GestureDescription.StrokeDescription currentStroke = null;
        private int sessionSeq = 0;

        private Handler ensureHandlerLocked() {
            if (callbackHandler == null) {
                callbackThread = new HandlerThread("astmora-a11y-touch", Process.THREAD_PRIORITY_URGENT_DISPLAY);
                callbackThread.start();
                callbackHandler = new Handler(callbackThread.getLooper());
            }
            return callbackHandler;
        }

        boolean handle(AccessibilityService svc, String op, int x, int y) {
            if (svc == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
                return false;
            }
            synchronized (lock) {
                if ("touch_down".equals(op) || "down".equals(op)) {
                    if (x < 0 || y < 0) return true;
                    sessionSeq++;
                    int mySeq = sessionSeq;
                    active = true;
                    pendingUp = false;
                    dispatching = true;
                    sessionStartMs = SystemClock.uptimeMillis();
                    lastStepAtMs = sessionStartMs;
                    strokeX = x;
                    strokeY = y;
                    latestX = x;
                    latestY = y;
                    upX = x;
                    upY = y;
                    Path p = new Path();
                    p.moveTo(x, y);
                    GestureDescription.StrokeDescription stroke =
                            new GestureDescription.StrokeDescription(p, 0L, INITIAL_HOLD_MS, true);
                    currentStroke = stroke;
                    dispatchLocked(svc, stroke, mySeq, true);
                    return true;
                }
                if ("touch_move".equals(op) || "move".equals(op)) {
                    if (active && x >= 0 && y >= 0) {
                        latestX = x;
                        latestY = y;
                    }
                    return true;
                }
                if ("touch_up".equals(op) || "up".equals(op)) {
                    if (!active) {
                        if (x >= 0 && y >= 0) {
                            Path p = new Path();
                            p.moveTo(x, y);
                            GestureDescription.StrokeDescription tap =
                                    new GestureDescription.StrokeDescription(p, 0L, 20L, false);
                            svc.dispatchGesture(
                                    new GestureDescription.Builder().addStroke(tap).build(),
                                    null,
                                    ensureHandlerLocked());
                        }
                        return true;
                    }
                    upX = x >= 0 ? x : latestX;
                    upY = y >= 0 ? y : latestY;
                    latestX = upX;
                    latestY = upY;
                    pendingUp = true;
                    if (!dispatching) {
                        stepLocked(svc, sessionSeq);
                    }
                    return true;
                }
                if ("touch_cancel".equals(op) || "cancel".equals(op)) {
                    if (active) {
                        upX = latestX;
                        upY = latestY;
                        pendingUp = true;
                        if (!dispatching) {
                            stepLocked(svc, sessionSeq);
                        }
                    }
                    return true;
                }
                return false;
            }
        }

        void cancelIfActive() {
            Host h = host;
            AccessibilityService svc = h == null ? null : h.getService();
            synchronized (lock) {
                if (!active) return;
                pendingUp = true;
                upX = latestX;
                upY = latestY;
                if (svc != null && !dispatching) {
                    stepLocked(svc, sessionSeq);
                } else if (svc == null) {
                    resetLocked();
                }
            }
        }

        private void stepLocked(AccessibilityService svc, int seq) {
            if (seq != sessionSeq || !active || currentStroke == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
                if (seq == sessionSeq) resetLocked();
                return;
            }
            long nowMs = SystemClock.uptimeMillis();
            boolean timedOut = (nowMs - sessionStartMs) >= MAX_SESSION_MS;
            boolean finish = pendingUp || timedOut;
            int targetX = finish ? upX : latestX;
            int targetY = finish ? upY : latestY;
            boolean moved = (targetX != strokeX || targetY != strokeY);
            Path p = new Path();
            p.moveTo(strokeX, strokeY);
            if (moved) {
                p.lineTo(targetX, targetY);
            }
            long dt = Math.max(1L, nowMs - lastStepAtMs);
            lastStepAtMs = nowMs;
            long moveSegMs = Math.max(MIN_MOVE_SEG_MS, Math.min(MAX_MOVE_SEG_MS, dt));
            long durMs = finish
                    ? (moved ? FINAL_DRAG_UP_MS : FINAL_TAP_UP_MS)
                    : (moved ? moveSegMs : IDLE_HOLD_MS);
            GestureDescription.StrokeDescription next;
            try {
                next = currentStroke.continueStroke(p, 0L, durMs, !finish);
            } catch (Throwable ignored) {
                resetLocked();
                return;
            }
            strokeX = targetX;
            strokeY = targetY;
            currentStroke = next;
            dispatching = true;
            dispatchLocked(svc, next, seq, !finish);
        }

        private void dispatchLocked(
                AccessibilityService svc,
                GestureDescription.StrokeDescription stroke,
                int seq,
                boolean willContinue) {
            GestureDescription gd = new GestureDescription.Builder().addStroke(stroke).build();
            boolean accepted = false;
            try {
                accepted = svc.dispatchGesture(
                        gd,
                        new AccessibilityService.GestureResultCallback() {
                            @Override
                            public void onCompleted(GestureDescription gestureDescription) {
                                synchronized (lock) {
                                    if (seq != sessionSeq) return;
                                    dispatching = false;
                                    if (!willContinue) {
                                        resetLocked();
                                    } else {
                                        stepLocked(svc, seq);
                                    }
                                }
                            }

                            @Override
                            public void onCancelled(GestureDescription gestureDescription) {
                                synchronized (lock) {
                                    if (seq != sessionSeq) return;
                                    resetLocked();
                                }
                            }
                        },
                        ensureHandlerLocked());
            } catch (Throwable ignored) {
            }
            if (!accepted) {
                resetLocked();
            }
        }

        private void resetLocked() {
            active = false;
            dispatching = false;
            pendingUp = false;
            currentStroke = null;
        }
    }

    public static boolean dispatchRealtimeTouch(String op, int x, int y) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return false;
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (svc == null) return false;
        return REALTIME_TOUCH.handle(svc, op, x, y);
    }

    public static void cancelRealtimeTouch() {
        REALTIME_TOUCH.cancelIfActive();
    }

    public static JSONObject performDirectHumanInputSync(JSONObject args) throws Exception {
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (h == null || svc == null) {
            return agentErr("accessibility_disabled: 请在手机无障碍设置中启用 Astmora 辅助服务");
        }
        if (args == null) {
            return agentErr("ui_action_invalid");
        }
        String opRaw = args.optString("operation", args.optString("action", "")).trim();
        if (opRaw.isEmpty()) {
            return agentErr("ui_action_invalid: 缺少 operation");
        }
        String op = opRaw.toLowerCase(Locale.ROOT);
        if ("key".equals(op)) {
            String keyName = args.optString("key", "").trim().toLowerCase(Locale.ROOT);
            if (keyName.isEmpty()) {
                return agentErr("ui_action_invalid: 缺少按键名 key");
            }
            op = keyName;
        }
        int displayId = Math.max(
                Display.DEFAULT_DISPLAY,
                args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY)));

        if (isGlobalOrKeyOp(op) || "backspace".equals(op) || "del".equals(op) || "mute".equals(op)) {
            boolean ok = performAccessibilityGlobalKey(svc, op);
            if (!ok) {
                return agentErr("ui_action_failed: 无障碍无法执行按键 " + op);
            }
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("operation", op);
            out.put("method", "accessibility_direct_key");
            return out;
        }

        if (("tap".equals(op) || "click".equals(op) || "long_press".equals(op) || "longtap".equals(op))
                && args.has("x") && args.has("y")) {
            int x = args.optInt("x", -1);
            int y = args.optInt("y", -1);
            if (x < 0 || y < 0) {
                return agentErr("ui_action_invalid: 非法坐标");
            }
            if (displayId > Display.DEFAULT_DISPLAY) {
                return agentErr("virtual_display_input_requires_shell");
            }
            boolean longPress = "long_press".equals(op) || "longtap".equals(op) || args.optBoolean("longPress", false);
            int dur = args.optInt("durationMs", args.optInt("duration_ms", longPress ? 520 : 25));
            h.performTap(x, y, dur);
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("operation", op);
            out.put("method", "accessibility_direct_gesture");
            return out;
        }

        if ("swipe".equals(op) || "scroll".equals(op)) {
            if (displayId > Display.DEFAULT_DISPLAY) {
                return agentErr("virtual_display_input_requires_shell");
            }
            if ("swipe".equals(op)) {
                int x1 = args.optInt("x1", args.optInt("x", -1));
                int y1 = args.optInt("y1", args.optInt("y", -1));
                int x2 = args.optInt("x2", -1);
                int y2 = args.optInt("y2", -1);
                int dur = args.optInt("durationMs", args.optInt("duration_ms", 130));
                if (x1 < 0 || y1 < 0 || x2 < 0 || y2 < 0) {
                    return agentErr("ui_action_invalid: swipe 缺少坐标");
                }
                h.performSwipe(x1, y1, x2, y2, dur);
            } else {
                int[] phys = queryPhysicalSize(svc);
                int pw = Math.max(320, phys[0]);
                int ph = Math.max(480, phys[1]);
                String dir = args.optString("direction", "down").trim().toLowerCase(Locale.ROOT);
                if ("up".equals(dir)) {
                    h.performSwipe(pw / 2, (int) (ph * 0.28f), pw / 2, (int) (ph * 0.74f), 110);
                } else if ("left".equals(dir)) {
                    h.performSwipe((int) (pw * 0.80f), ph / 2, (int) (pw * 0.20f), ph / 2, 110);
                } else if ("right".equals(dir)) {
                    h.performSwipe((int) (pw * 0.20f), ph / 2, (int) (pw * 0.80f), ph / 2, 110);
                } else {
                    h.performSwipe(pw / 2, (int) (ph * 0.74f), pw / 2, (int) (ph * 0.28f), 110);
                }
            }
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("operation", op);
            out.put("method", "accessibility_direct_gesture");
            return out;
        }

        if ("type".equals(op) || "settext".equals(op) || "cleartext".equals(op)) {
            String value = "cleartext".equals(op) ? "" : args.optString("text", "");
            boolean clear = args.optBoolean("clear", "settext".equals(op) || "cleartext".equals(op));
            boolean submit = args.optBoolean("submit", false);
            AccessibilityNodeInfo root = resolveRootForDisplay(svc, displayId);
            AccessibilityNodeInfo node = findEditableNode(svc, root);
            if (node == null) {
                return agentErr("ui_node_missing: 未找到当前聚焦的输入框，请先点击输入框");
            }
            boolean filled = fillEditableNode(svc, node, value, clear);
            if (!filled) {
                return agentErr("ui_action_failed: 无法向当前输入框写入文本");
            }
            if (submit && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                try {
                    node.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.getId());
                } catch (Throwable ignored) {
                }
            }
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("operation", op);
            out.put("method", "accessibility_direct_text");
            return out;
        }

        return performAgentActionSync(args, false, null);
    }

    private static boolean performAccessibilityGlobalKey(AccessibilityService svc, String op) {
        if ("back".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK);
        if ("home".equals(op)) {
            if (ai.astmora.workbench.launcher.AstmoraLauncherController.launchHomeIfPreferred(svc)) {
                return true;
            }
            return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME);
        }
        if ("recents".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_RECENTS);
        if ("notifications".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS);
        if ("quick_settings".equals(op) || "quick-settings".equals(op)) {
            return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS);
        }
        if ("lock".equals(op) && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN);
        }
        if ("power".equals(op)) {
            return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_POWER_DIALOG);
        }
        if ("volume_up".equals(op) || "volume-up".equals(op)) {
            AudioManager am = (AudioManager) svc.getSystemService(Context.AUDIO_SERVICE);
            if (am != null) {
                am.adjustStreamVolume(AudioManager.STREAM_MUSIC, AudioManager.ADJUST_RAISE, AudioManager.FLAG_SHOW_UI);
                return true;
            }
            return false;
        }
        if ("volume_down".equals(op) || "volume-down".equals(op)) {
            AudioManager am = (AudioManager) svc.getSystemService(Context.AUDIO_SERVICE);
            if (am != null) {
                am.adjustStreamVolume(AudioManager.STREAM_MUSIC, AudioManager.ADJUST_LOWER, AudioManager.FLAG_SHOW_UI);
                return true;
            }
            return false;
        }
        if ("mute".equals(op)) {
            AudioManager am = (AudioManager) svc.getSystemService(Context.AUDIO_SERVICE);
            if (am != null) {
                am.adjustStreamVolume(AudioManager.STREAM_MUSIC, AudioManager.ADJUST_TOGGLE_MUTE, AudioManager.FLAG_SHOW_UI);
                return true;
            }
            return false;
        }
        if ("backspace".equals(op) || "del".equals(op)) {
            AccessibilityNodeInfo node = svc.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
            if (node != null && node.isEditable()) {
                CharSequence cur = node.isShowingHintText() ? "" : node.getText();
                if (cur != null && cur.length() > 0) {
                    Bundle b = new Bundle();
                    b.putCharSequence(
                            AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,
                            cur.subSequence(0, cur.length() - 1));
                    return node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, b);
                }
                return true;
            }
            return false;
        }
        if ("enter".equals(op)) {
            AccessibilityNodeInfo node = svc.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
            if (node != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                try {
                    return node.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.getId());
                } catch (Throwable ignored) {
                }
            }
            return false;
        }
        return false;
    }

    private static boolean isGlobalOrKeyOp(String op) {
        return "back".equals(op) || "home".equals(op) || "recents".equals(op)
                || "enter".equals(op) || "notifications".equals(op)
                || "quick_settings".equals(op) || "quick-settings".equals(op)
                || "lock".equals(op) || "power".equals(op) || "wakeup".equals(op)
                || "volume_up".equals(op) || "volume-up".equals(op)
                || "volume_down".equals(op) || "volume-down".equals(op);
    }

    private static final class TextMatch {
        final AccessibilityNodeInfo node;
        final String error;

        TextMatch(AccessibilityNodeInfo node, String error) {
            this.node = node;
            this.error = error;
        }
    }

    private static TextMatch resolveNodeByText(AccessibilityNodeInfo root, String wanted) {
        if (root == null || wanted == null || wanted.isEmpty()) {
            return new TextMatch(null, "text_not_found");
        }
        ArrayList<AccessibilityNodeInfo> exactHits = new ArrayList<>();
        ArrayList<AccessibilityNodeInfo> partialHits = new ArrayList<>();
        ArrayDeque<AccessibilityNodeInfo> q = new ArrayDeque<>();
        q.add(root);
        int seen = 0;
        String wantedLow = wanted.toLowerCase(Locale.ROOT);
        while (!q.isEmpty() && seen < 500) {
            AccessibilityNodeInfo n = q.poll();
            if (n == null) continue;
            seen++;
            String t = shortText(n.getText()).trim();
            String d = shortText(n.getContentDescription()).trim();
            boolean exact = wanted.equals(t) || wanted.equals(d);
            boolean partial = !exact && (t.toLowerCase(Locale.ROOT).contains(wantedLow)
                    || d.toLowerCase(Locale.ROOT).contains(wantedLow));
            if (exact || partial) {
                AccessibilityNodeInfo row = clickableAncestorOrSelf(n);
                if (row != null) {
                    if (exact) exactHits.add(row);
                    else partialHits.add(row);
                }
            }
            int cc = safeChildCount(n);
            for (int c = 0; c < cc; c++) {
                AccessibilityNodeInfo ch = safeChildAt(n, c);
                if (ch != null) q.add(ch);
            }
        }
        ArrayList<AccessibilityNodeInfo> chosen = !exactHits.isEmpty() ? exactHits : partialHits;
        if (chosen.isEmpty()) {
            return new TextMatch(null, "text_not_found: 未找到包含「" + wanted + "」的可点击控件");
        }
        for (AccessibilityNodeInfo cand : chosen) {
            try {
                if (cand.isVisibleToUser()) {
                    return new TextMatch(cand, null);
                }
            } catch (Throwable ignored) {
            }
        }
        return new TextMatch(chosen.get(0), null);
    }

    private static AccessibilityNodeInfo clickableAncestorOrSelf(AccessibilityNodeInfo node) {
        AccessibilityNodeInfo cur = node;
        for (int depth = 0; cur != null && depth < 10; depth++) {
            try {
                if (cur.isClickable() && cur.isEnabled()) {
                    Rect r = new Rect();
                    cur.getBoundsInScreen(r);
                    if (!r.isEmpty()) return cur;
                }
                cur = cur.getParent();
            } catch (Throwable ignored) {
                break;
            }
        }
        return node;
    }

    private static boolean containsSensitivePrompt(AccessibilityNodeInfo root) {
        if (root == null) return false;
        ArrayDeque<AccessibilityNodeInfo> q = new ArrayDeque<>();
        q.add(root);
        int seen = 0;
        while (!q.isEmpty() && seen < 160) {
            AccessibilityNodeInfo n = q.poll();
            if (n == null) continue;
            seen++;
            if (passwordField(n)) return true;
            String label = controlLabel(n);
            if (label.length() >= 2 && label.length() <= 40 && BIOMETRIC_PROMPT.matcher(label).find()) {
                return true;
            }
            int cc = safeChildCount(n);
            for (int c = 0; c < cc; c++) {
                AccessibilityNodeInfo ch = safeChildAt(n, c);
                if (ch != null) q.add(ch);
            }
        }
        return false;
    }

    private static boolean passwordField(AccessibilityNodeInfo node) {
        try {
            if (node.isPassword()) return true;
            if (!node.isEditable()) return false;
            String hint = ((Build.VERSION.SDK_INT >= 26 ? shortText(node.getHintText()) : "")
                    + " " + shortText(node.getContentDescription())).toLowerCase(Locale.ROOT);
            return hint.contains("密码") || hint.contains("password") || hint.contains("passcode");
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static String controlLabel(AccessibilityNodeInfo node) {
        if (node == null) return "";
        String direct = nodeLabel(node);
        if (!direct.isEmpty()) return direct;
        int cc = safeChildCount(node);
        if (cc <= 0 || cc > 3) return "";
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < cc; i++) {
            String l = nodeLabel(safeChildAt(node, i));
            if (!l.isEmpty()) {
                if (sb.length() > 0) sb.append(' ');
                sb.append(l);
            }
        }
        return sb.toString().trim();
    }

    private static String nodeLabel(AccessibilityNodeInfo node) {
        if (node == null) return "";
        String t = shortText(node.getText()).trim();
        if (!t.isEmpty()) return t;
        String d = shortText(node.getContentDescription()).trim();
        if (!d.isEmpty()) return d;
        if (Build.VERSION.SDK_INT >= 26) {
            String h = shortText(node.getHintText()).trim();
            if (!h.isEmpty()) return h;
        }
        return "";
    }

    private static String treeSignature(AccessibilityNodeInfo root) {
        if (!usableRoot(root)) return "";
        StringBuilder sb = new StringBuilder();
        sb.append(root.getPackageName()).append('\n');
        ArrayDeque<AccessibilityNodeInfo> q = new ArrayDeque<>();
        q.add(root);
        int count = 0;
        while (!q.isEmpty() && count < 80) {
            AccessibilityNodeInfo n = q.poll();
            if (n == null) continue;
            count++;
            Rect b = new Rect();
            n.getBoundsInScreen(b);
            sb.append(shortText(n.getText())).append('|')
                    .append(shortText(n.getContentDescription())).append('|')
                    .append(n.isChecked() ? '1' : '0')
                    .append(n.isFocused() ? '1' : '0')
                    .append(n.isSelected() ? '1' : '0').append('|')
                    .append(b.left / 4).append(',').append(b.top / 4).append('\n');
            int cc = safeChildCount(n);
            for (int c = 0; c < cc; c++) {
                AccessibilityNodeInfo ch = safeChildAt(n, c);
                if (ch != null) q.add(ch);
            }
        }
        return sb.toString();
    }

    private static boolean usableRoot(AccessibilityNodeInfo root) {
        if (root == null) return false;
        try {
            Rect b = new Rect();
            root.getBoundsInScreen(b);
            return root.getChildCount() > 0 && !b.isEmpty();
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static int safeChildCount(AccessibilityNodeInfo n) {
        try {
            return n == null ? 0 : n.getChildCount();
        } catch (Throwable ignored) {
            return 0;
        }
    }

    private static AccessibilityNodeInfo safeChildAt(AccessibilityNodeInfo n, int i) {
        try {
            return n == null ? null : n.getChild(i);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static String shortText(CharSequence cs) {
        if (cs == null) return "";
        String s = cs.toString();
        return s.length() > 120 ? s.substring(0, 120) : s;
    }

    private static JSONObject boundsObj(Rect b) throws Exception {
        JSONObject o = new JSONObject();
        o.put("left", b.left);
        o.put("top", b.top);
        o.put("width", b.width());
        o.put("height", b.height());
        return o;
    }

    private static JSONObject sensitiveBlocked(String detail) throws Exception {
        JSONObject out = new JSONObject();
        out.put("ok", false);
        out.put("error", "sensitive_confirm_required");
        out.put("detail", detail);
        return out;
    }

    private static JSONObject agentErr(String msg) throws Exception {
        JSONObject out = new JSONObject();
        out.put("ok", false);
        out.put("error", msg);
        return out;
    }
}
