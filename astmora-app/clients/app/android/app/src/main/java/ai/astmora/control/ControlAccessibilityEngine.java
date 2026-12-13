package ai.astmora.control;

import android.accessibilityservice.AccessibilityService;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.hardware.HardwareBuffer;
import android.os.Build;
import android.os.Bundle;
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
        Host h = host;
        AccessibilityService svc = h == null ? null : h.getService();
        if (svc == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return null;
        }
        CountDownLatch latch = new CountDownLatch(1);
        AtomicReference<Bitmap> holder = new AtomicReference<>(null);
        try {
            svc.takeScreenshot(
                    displayId >= 0 ? displayId : Display.DEFAULT_DISPLAY,
                    svc.getMainExecutor(),
                    new AccessibilityService.TakeScreenshotCallback() {
                        @Override
                        public void onSuccess(AccessibilityService.ScreenshotResult screenshot) {
                            try (HardwareBuffer hb = screenshot.getHardwareBuffer()) {
                                Bitmap hw = Bitmap.wrapHardwareBuffer(hb, screenshot.getColorSpace());
                                if (hw != null) {
                                    holder.set(hw.copy(Bitmap.Config.ARGB_8888, false));
                                    hw.recycle();
                                }
                            } catch (Throwable ignored) {
                            } finally {
                                latch.countDown();
                            }
                        }

                        @Override
                        public void onFailure(int errorCode) {
                            latch.countDown();
                        }
                    });
            latch.await(Math.max(500L, timeoutMs), TimeUnit.MILLISECONDS);
        } catch (Throwable ignored) {
        }
        return holder.get();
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
        if ("type".equals(op) || "settext".equals(op) || "cleartext".equals(op)) {
            String value = "cleartext".equals(op) ? "" : text;
            boolean clear = args.optBoolean("clear", "settext".equals(op) || "cleartext".equals(op));
            boolean submit = args.optBoolean("submit", false);
            AccessibilityNodeInfo node = null;
            if (!target.isEmpty()) {
                node = resolveNodeTarget(target, displayId);
            }
            if (node == null) {
                node = findEditableNode(svc, beforeRoot);
            }
            if (node != null) {
                if (!confirmSensitive && passwordField(node)) {
                    return sensitiveBlocked("目标为密码输入框，需用户接管输入");
                }
                boolean filled = fillEditableNode(svc, node, value, clear);
                if (filled) {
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
                    return finishActionAndObserve(svc, displayId, op, target, beforeSig, "accessibility_node");
                }
            }
            if (shellPrivileged && shellInvoker != null) {
                JSONObject shellArgs = new JSONObject();
                shellArgs.put("operation", "type");
                shellArgs.put("text", value);
                shellArgs.put("clear", clear);
                shellArgs.put("submit", submit);
                shellArgs.put("displayId", displayId);
                JSONObject shellRes = shellInvoker.invoke(
                        new JSONObject().put("cmd", "shell.input").put("arguments", shellArgs));
                if (shellRes != null && shellRes.optBoolean("ok", false)) {
                    return finishActionAndObserve(svc, displayId, op, target, beforeSig, "shell_clipboard_paste");
                }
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
        final long[] pollDelaysMs = { 50L, 70L, 90L, 110L };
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
        out.put("effect", effect);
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

    private static boolean performAccessibilityGlobalKey(AccessibilityService svc, String op) {
        if ("back".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK);
        if ("home".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME);
        if ("recents".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_RECENTS);
        if ("notifications".equals(op)) return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS);
        if ("quick_settings".equals(op) || "quick-settings".equals(op)) {
            return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS);
        }
        if ("lock".equals(op) && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            return svc.performGlobalAction(AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN);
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
