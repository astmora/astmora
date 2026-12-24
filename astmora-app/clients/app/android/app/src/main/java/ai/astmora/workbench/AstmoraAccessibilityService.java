package ai.astmora.workbench;

import ai.astmora.control.AndroidControlExecutor;
import ai.astmora.control.ControlAccessibilityEngine;
import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.AccessibilityServiceInfo;
import android.accessibilityservice.GestureDescription;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Path;
import android.graphics.Rect;
import android.hardware.HardwareBuffer;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.SparseArray;
import android.view.Display;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.util.List;

import com.google.mlkit.vision.common.InputImage;
import com.google.mlkit.vision.text.Text;
import com.google.mlkit.vision.text.TextRecognition;
import com.google.mlkit.vision.text.TextRecognizer;
import com.google.mlkit.vision.text.chinese.ChineseTextRecognizerOptions;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Locale;

/**
 * 轻量本地悬浮球辅助服务（仅服务于本机悬浮球圈屏快问、划屏翻译、贴图识字与输入法避让）。
 * 远程设备操控与微信无障碍节点树能力已迁至 MoraDesk（`com.moradesk.mobile`）。
 */
public class AstmoraAccessibilityService extends AccessibilityService {
    private static final Object ROOT_ENABLE_LOCK = new Object();

    public interface Completion {
        void accept(JSONObject result);
        void reject(String code);
    }

    public interface BitmapCompletion {
        void accept(Bitmap bitmap);
        void reject(String code);
    }

    private static volatile AstmoraAccessibilityService instance;
    private static volatile String latestForegroundPackage = "";
    private static int pickSequence;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable syncImeBoundsRunnable = this::syncImeWindowBounds;
    private volatile boolean regionOcrRunning;
    private final ControlAccessibilityEngine.Host controlHost = new ControlAccessibilityEngine.Host() {
        @Override
        public AccessibilityService getService() {
            return AstmoraAccessibilityService.this;
        }

        @Override
        public String getCurrentForegroundPackage() {
            return currentForegroundPackage();
        }

        @Override
        public void performTap(int x, int y, int durationMs) {
            int clampedDur = Math.max(20, Math.min(durationMs, 1500));
            Path path = new Path();
            path.moveTo(x, y);
            path.lineTo(x, y);
            GestureDescription.StrokeDescription stroke =
                new GestureDescription.StrokeDescription(path, 0, clampedDur);
            dispatchGesture(new GestureDescription.Builder().addStroke(stroke).build(), null, null);
        }

        @Override
        public void performSwipe(int x0, int y0, int x1, int y1, int durationMs) {
            int clampedDur = Math.max(40, Math.min(durationMs, 1500));
            Path path = new Path();
            path.moveTo(x0, y0);
            path.lineTo(x1, y1);
            GestureDescription.StrokeDescription stroke =
                new GestureDescription.StrokeDescription(path, 0, clampedDur);
            dispatchGesture(new GestureDescription.Builder().addStroke(stroke).build(), null, null);
        }
    };

    public static String currentForegroundPackage() {
        return latestForegroundPackage == null ? "" : latestForegroundPackage;
    }

    public static boolean connected() {
        return instance != null;
    }

    public static boolean enabled(Context context) {
        if (selfServiceInfo(context) != null) return true;
        String services = Settings.Secure.getString(
            context.getContentResolver(),
            Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
        );
        if (services == null) return false;
        String full = context.getPackageName() + "/" + AstmoraAccessibilityService.class.getName();
        String compact = context.getPackageName() + "/.AstmoraAccessibilityService";
        return services.contains(full) || services.contains(compact);
    }

    public static boolean performAction(String operation) {
        AstmoraAccessibilityService svc = instance;
        if (svc == null) return false;
        if ("back".equals(operation)) return svc.performGlobalAction(GLOBAL_ACTION_BACK);
        if ("home".equals(operation)) {
            if (ai.astmora.workbench.launcher.AstmoraLauncherController.launchHomeIfPreferred(svc)) {
                return true;
            }
            return svc.performGlobalAction(GLOBAL_ACTION_HOME);
        }
        if ("recents".equals(operation)) return svc.performGlobalAction(GLOBAL_ACTION_RECENTS);
        if ("notifications".equals(operation)) return svc.performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS);
        if ("lock".equals(operation) && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            return svc.performGlobalAction(GLOBAL_ACTION_LOCK_SCREEN);
        }
        return false;
    }

    public static boolean clickAt(int x, int y, boolean longPress) {
        AstmoraAccessibilityService service = instance;
        if (service == null) return false;
        Path path = new Path();
        path.moveTo(x, y);
        GestureDescription.Builder builder = new GestureDescription.Builder();
        builder.addStroke(new GestureDescription.StrokeDescription(path, 0, longPress ? 520 : 60));
        return service.dispatchGesture(builder.build(), null, null);
    }

    public static boolean enableWithRoot(Context context) {
        synchronized (ROOT_ENABLE_LOCK) {
            String pkg = context.getPackageName();
            String target = pkg + "/" + AstmoraAccessibilityService.class.getName();
            String compact = pkg + "/.AstmoraAccessibilityService";
            String legacyAlias = pkg + "/com.google.android.accessibility.selecttospeak.SelectToSpeakService";
            String current = Settings.Secure.getString(
                context.getContentResolver(),
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
            );
            boolean flagReady = "1".equals(Settings.Secure.getString(
                context.getContentResolver(),
                Settings.Secure.ACCESSIBILITY_ENABLED
            ));
            boolean listReady = current != null && current.contains(target);
            if (connected() && listReady && flagReady) {
                return true;
            }
            String next = preferSelfService(current, target, compact, legacyAlias);
            if (!connected() && listReady) {
                String withoutSelf = removeSelfServices(current, target, compact, legacyAlias);
                if (writeSecureSettingWithFallback(
                        context, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES, withoutSelf)) {
                    try {
                        Thread.sleep(160);
                    } catch (InterruptedException ignored) {
                        Thread.currentThread().interrupt();
                    }
                    listReady = false;
                }
            }
            if (!listReady) {
                writeSecureSettingWithFallback(context, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES, next);
                current = Settings.Secure.getString(
                    context.getContentResolver(),
                    Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
                );
                listReady = current != null && current.contains(target);
            }
            if (!flagReady) {
                writeSecureSettingWithFallback(context, Settings.Secure.ACCESSIBILITY_ENABLED, "1");
                flagReady = "1".equals(Settings.Secure.getString(
                    context.getContentResolver(),
                    Settings.Secure.ACCESSIBILITY_ENABLED
                ));
            }
            return listReady && flagReady;
        }
    }

    public static boolean ensureConnected(Context context) {
        if (connected()) return true;
        if (!enableWithRoot(context)) {
            return enabled(context);
        }
        long deadline = android.os.SystemClock.elapsedRealtime() + 1500L;
        while (!connected() && android.os.SystemClock.elapsedRealtime() < deadline) {
            try {
                Thread.sleep(80);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
                break;
            }
        }
        return connected() || selfServiceInfo(context) != null;
    }

    static String removeSelfServices(String current, String target, String compact, String legacyAlias) {
        if (current == null || current.trim().isEmpty()) {
            return "";
        }
        ArrayList<String> kept = new ArrayList<>();
        for (String part : current.split(":")) {
            String item = part.trim();
            if (item.isEmpty() || item.equals(target) || item.equals(compact) || item.equals(legacyAlias)) {
                continue;
            }
            kept.add(item);
        }
        return String.join(":", kept);
    }

    static String preferSelfService(String current, String target, String compact, String legacyAlias) {
        String kept = removeSelfServices(current, target, compact, legacyAlias);
        return kept.isEmpty() ? target : (kept + ":" + target);
    }

    private static boolean writeSecureSettingWithFallback(Context context, String key, String value) {
        try {
            if (Settings.Secure.putString(context.getContentResolver(), key, value)) {
                return true;
            }
        } catch (Throwable ignored) {
        }
        String pkg = context.getPackageName();
        String script = "appops set '" + pkg + "' ACCESS_RESTRICTED_SETTINGS allow 2>/dev/null || true; "
            + "pm grant '" + pkg + "' android.permission.WRITE_SECURE_SETTINGS 2>/dev/null || true; "
            + "settings put secure '" + key + "' '" + value.replace("'", "'\"'\"'") + "'";
        return execRootCommand(new String[]{"su", "-c", script})
            || execRootCommand(new String[]{"su", "0", "sh", "-c", script});
    }

    private static boolean execRootCommand(String[] command) {
        Process process = null;
        try {
            process = Runtime.getRuntime().exec(command);
            return process.waitFor(4, java.util.concurrent.TimeUnit.SECONDS) && process.exitValue() == 0;
        } catch (Exception ignored) {
            return false;
        } finally {
            if (process != null) process.destroy();
        }
    }

    private static AccessibilityServiceInfo selfServiceInfo(Context context) {
        AccessibilityManager manager = (AccessibilityManager) context.getSystemService(Context.ACCESSIBILITY_SERVICE);
        if (manager == null) return null;
        for (AccessibilityServiceInfo info : manager.getEnabledAccessibilityServiceList(
                AccessibilityServiceInfo.FEEDBACK_ALL_MASK)) {
            android.content.ComponentName component = android.content.ComponentName.unflattenFromString(info.getId());
            if (component != null
                    && component.getPackageName().equals(context.getPackageName())
                    && component.getClassName().equals(AstmoraAccessibilityService.class.getName())) {
                return info;
            }
        }
        return null;
    }

    /** Return the smallest useful target under a dragged overlay point (floating ball picker). */
    public static JSONObject targetAt(int x, int y) {
        AstmoraAccessibilityService service = instance;
        if (service == null) return null;

        AccessibilityNodeInfo best = null;
        Rect bestBounds = new Rect();
        boolean bestVisible = false;
        int bestLayer = Integer.MIN_VALUE;
        int bestArea = Integer.MAX_VALUE;
        for (AccessibilityWindowInfo window : service.pointerWindows()) {
            if (window == null || window.getType() == AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY) continue;
            AccessibilityNodeInfo root = window.getRoot();
            if (root == null) continue;
            Rect rootBounds = new Rect();
            root.getBoundsInScreen(rootBounds);
            if (AstmoraOverlayService.ownsWindow(rootBounds)) continue;
            if (!rootBounds.isEmpty() && !rootBounds.contains(x, y)) continue;

            int layer = window.getLayer();
            ArrayDeque<AccessibilityNodeInfo> queue = new ArrayDeque<>();
            queue.add(root);
            int visited = 0;
            while (!queue.isEmpty() && visited < 600) {
                AccessibilityNodeInfo node = queue.poll();
                if (node == null) continue;
                visited += 1;
                Rect bounds = new Rect();
                node.getBoundsInScreen(bounds);
                boolean useful = !bounds.isEmpty()
                    && bounds.contains(x, y)
                    && (actionable(node) || nodeLabel(node).length() > 0);
                if (useful) {
                    boolean visible = node.isVisibleToUser();
                    int area = Math.max(1, bounds.width() * bounds.height());
                    boolean better;
                    if (best == null) better = true;
                    else if (visible != bestVisible) better = visible;
                    else if (layer != bestLayer) better = layer > bestLayer;
                    else better = area < bestArea;
                    if (better) {
                        best = node;
                        bestBounds = new Rect(bounds);
                        bestVisible = visible;
                        bestLayer = layer;
                        bestArea = area;
                    }
                }
                for (int child = 0; child < node.getChildCount(); child += 1) {
                    AccessibilityNodeInfo childNode = node.getChild(child);
                    if (childNode != null) queue.add(childNode);
                }
            }
        }
        if (best == null) return null;

        pickSequence += 1;
        JSONObject result = new JSONObject();
        result.put("target", "pick-" + pickSequence);
        String label = nodeLabel(best);
        if (label.isEmpty()) label = nearestText(best, x, y);
        result.put("text", label);
        result.put("role", role(best));
        result.put("bounds", boundsView(bestBounds));
        result.put("center", point(bestBounds.centerX(), bestBounds.centerY()));
        result.put("clickable", best.isClickable());
        result.put("editable", best.isEditable());
        result.put("scrollable", best.isScrollable());
        result.put("enabled", best.isEnabled());
        return result;
    }

    private java.util.List<AccessibilityWindowInfo> pointerWindows() {
        ArrayList<AccessibilityWindowInfo> windows = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 30) {
            android.util.SparseArray<java.util.List<AccessibilityWindowInfo>> byDisplay = getWindowsOnAllDisplays();
            java.util.List<AccessibilityWindowInfo> values = byDisplay == null ? null : byDisplay.get(Display.DEFAULT_DISPLAY);
            if (values != null) windows.addAll(values);
        }
        if (windows.isEmpty()) {
            java.util.List<AccessibilityWindowInfo> values = getWindows();
            if (values != null) windows.addAll(values);
        }
        return windows;
    }

    /** Crop a physical-screen rectangle and return the bitmap for floating ball Pin / QuickAsk / Translate. */
    public static void captureRegionBitmap(Rect requested, BitmapCompletion completion) {
        AstmoraAccessibilityService service = instance;
        if (service == null) {
            completion.reject("accessibility_disabled");
            return;
        }
        if (Build.VERSION.SDK_INT < 30) {
            completion.reject("ui_capture_unsupported");
            return;
        }
        try {
            service.takeScreenshot(
                Display.DEFAULT_DISPLAY,
                service.handler::post,
                new TakeScreenshotCallback() {
                    @Override
                    public void onSuccess(ScreenshotResult screenshot) {
                        Bitmap source = null;
                        try {
                            HardwareBuffer buffer = screenshot.getHardwareBuffer();
                            Bitmap wrapped = buffer == null ? null : Bitmap.wrapHardwareBuffer(buffer, screenshot.getColorSpace());
                            source = wrapped == null ? null : wrapped.copy(Bitmap.Config.ARGB_8888, false);
                            if (wrapped != null && wrapped != source) wrapped.recycle();
                            if (source == null || source.getWidth() < 2 || source.getHeight() < 2) {
                                if (source != null) source.recycle();
                                completion.reject("region_capture_failed");
                                return;
                            }
                            if (requested == null) {
                                completion.accept(source);
                                return;
                            }
                            Rect crop = new Rect(requested);
                            if (!crop.intersect(0, 0, source.getWidth(), source.getHeight())
                                    || crop.width() < 8 || crop.height() < 8) {
                                source.recycle();
                                completion.reject("region_capture_invalid");
                                return;
                            }
                            Bitmap region = Bitmap.createBitmap(source, crop.left, crop.top, crop.width(), crop.height());
                            if (region != source) source.recycle();
                            if (region == null) {
                                completion.reject("region_capture_failed");
                                return;
                            }
                            completion.accept(region);
                        } catch (Exception error) {
                            if (source != null && !source.isRecycled()) source.recycle();
                            completion.reject("region_capture_failed");
                        } finally {
                            HardwareBuffer buffer = screenshot.getHardwareBuffer();
                            if (buffer != null) buffer.close();
                        }
                    }

                    @Override
                    public void onFailure(int errorCode) {
                        completion.reject("region_capture_failed");
                    }
                }
            );
        } catch (Exception error) {
            completion.reject("region_capture_failed");
        }
    }

    public static void captureFullScreenBitmap(BitmapCompletion completion) {
        captureRegionBitmap(null, completion);
    }

    public static void recognizeRegion(Rect requested, Completion completion) {
        AstmoraAccessibilityService service = instance;
        if (service == null) {
            completion.reject("accessibility_disabled");
            return;
        }
        if (Build.VERSION.SDK_INT < 30) {
            completion.reject("ui_capture_unsupported");
            return;
        }
        if (service.regionOcrRunning) {
            completion.reject("ocr_busy");
            return;
        }
        service.regionOcrRunning = true;
        captureRegionBitmap(requested, new BitmapCompletion() {
            @Override
            public void accept(Bitmap region) {
                Rect crop = requested == null
                    ? new Rect(0, 0, region.getWidth(), region.getHeight())
                    : new Rect(requested);
                runMlKitOcrOnBitmapOwned(region, crop, new Completion() {
                    @Override
                    public void accept(JSONObject result) {
                        service.regionOcrRunning = false;
                        service.handler.post(() -> completion.accept(result));
                    }

                    @Override
                    public void reject(String code) {
                        service.regionOcrRunning = false;
                        service.handler.post(() -> completion.reject(code));
                    }
                });
            }

            @Override
            public void reject(String code) {
                service.regionOcrRunning = false;
                service.handler.post(() -> completion.reject(code));
            }
        });
    }

    public static void recognizeBitmap(Bitmap bitmap, Completion completion) {
        if (bitmap == null || bitmap.isRecycled() || bitmap.getWidth() < 4 || bitmap.getHeight() < 4) {
            completion.reject("bitmap_ocr_invalid");
            return;
        }
        Bitmap copy;
        try {
            copy = bitmap.copy(Bitmap.Config.ARGB_8888, false);
        } catch (Throwable error) {
            completion.reject("bitmap_ocr_invalid");
            return;
        }
        if (copy == null) {
            completion.reject("bitmap_ocr_invalid");
            return;
        }
        Handler mainHandler = new Handler(Looper.getMainLooper());
        Rect fullBounds = new Rect(0, 0, copy.getWidth(), copy.getHeight());
        runMlKitOcrOnBitmapOwned(copy, fullBounds, new Completion() {
            @Override
            public void accept(JSONObject result) {
                mainHandler.post(() -> completion.accept(result));
            }

            @Override
            public void reject(String code) {
                mainHandler.post(() -> completion.reject(code));
            }
        });
    }

    public static String recognizeBitmapSync(Bitmap bitmap, long timeoutMs) {
        if (bitmap == null || bitmap.isRecycled() || Looper.myLooper() == Looper.getMainLooper()) {
            return "";
        }
        Bitmap copy;
        try {
            copy = bitmap.copy(Bitmap.Config.ARGB_8888, false);
        } catch (Throwable error) {
            return "";
        }
        if (copy == null) return "";
        final java.util.concurrent.CountDownLatch latch = new java.util.concurrent.CountDownLatch(1);
        final String[] holder = new String[] {""};
        Rect fullBounds = new Rect(0, 0, copy.getWidth(), copy.getHeight());
        runMlKitOcrOnBitmapOwned(copy, fullBounds, new Completion() {
            @Override
            public void accept(JSONObject result) {
                holder[0] = result == null ? "" : result.optString("text", "").trim();
                latch.countDown();
            }

            @Override
            public void reject(String code) {
                latch.countDown();
            }
        });
        try {
            latch.await(Math.max(300L, timeoutMs), java.util.concurrent.TimeUnit.MILLISECONDS);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
        return holder[0] == null ? "" : holder[0];
    }

    private static void runMlKitOcrOnBitmapOwned(Bitmap ownedRegion, Rect cropBounds, Completion completion) {
        try {
            int origW = ownedRegion.getWidth();
            int origH = ownedRegion.getHeight();
            Bitmap ocrInput;
            float longEdge = Math.max(origW, origH);
            float inputScale = Math.min(1.0f, 1440.0f / longEdge);
            if (inputScale < 1.0f) {
                Bitmap scaled = Bitmap.createScaledBitmap(
                    ownedRegion,
                    Math.max(1, Math.round(origW * inputScale)),
                    Math.max(1, Math.round(origH * inputScale)),
                    true
                );
                if (scaled != ownedRegion) ownedRegion.recycle();
                ocrInput = scaled;
            } else {
                ocrInput = ownedRegion;
            }
            final Bitmap input = ocrInput;
            final float outputScaleX = origW / (float) Math.max(1, input.getWidth());
            final float outputScaleY = origH / (float) Math.max(1, input.getHeight());

            TextRecognizer recognizer = TextRecognition.getClient(
                new ChineseTextRecognizerOptions.Builder().build()
            );
            recognizer.process(InputImage.fromBitmap(input, 0))
                .addOnSuccessListener(text -> {
                    input.recycle();
                    recognizer.close();
                    completion.accept(regionOcrResult(text, cropBounds, outputScaleX, outputScaleY));
                })
                .addOnFailureListener(error -> {
                    input.recycle();
                    recognizer.close();
                    completion.reject("region_ocr_failed");
                });
        } catch (Throwable error) {
            if (!ownedRegion.isRecycled()) ownedRegion.recycle();
            completion.reject("region_ocr_failed");
        }
    }

    private static JSONObject regionOcrResult(Text text, Rect crop, float scaleX, float scaleY) {
        JSONArray blocks = new JSONArray();
        JSONArray lines = new JSONArray();
        StringBuilder joined = new StringBuilder();
        for (Text.TextBlock block : text.getTextBlocks()) {
            StringBuilder blockSb = new StringBuilder();
            Rect rawBlockBounds = block.getBoundingBox();
            Rect scaledBlockBounds = new Rect();
            if (rawBlockBounds != null) {
                scaledBlockBounds.set(
                    Math.round(rawBlockBounds.left * scaleX),
                    Math.round(rawBlockBounds.top * scaleY),
                    Math.round(rawBlockBounds.right * scaleX),
                    Math.round(rawBlockBounds.bottom * scaleY)
                );
            }
            for (Text.Line line : block.getLines()) {
                String value = line.getText().trim();
                if (value.isEmpty()) continue;
                JSONObject item = new JSONObject();
                item.put("text", value);
                Rect rawBounds = line.getBoundingBox();
                Rect bounds = new Rect();
                if (rawBounds != null) bounds.set(rawBounds);
                bounds.left = Math.round(bounds.left * scaleX);
                bounds.top = Math.round(bounds.top * scaleY);
                bounds.right = Math.round(bounds.right * scaleX);
                bounds.bottom = Math.round(bounds.bottom * scaleY);
                item.put("bounds", boundsView(bounds));
                lines.put(item);
                if (blockSb.length() > 0) blockSb.append('\n');
                blockSb.append(value);
                if (joined.length() > 0) joined.append('\n');
                joined.append(value);
            }
            if (blockSb.length() > 0) {
                JSONObject blockObj = new JSONObject();
                blockObj.put("text", blockSb.toString());
                blockObj.put("bounds", boundsView(scaledBlockBounds));
                blocks.put(blockObj);
            }
        }
        JSONObject result = new JSONObject();
        result.put("text", joined.toString());
        result.put("lineCount", lines.length());
        result.put("blockCount", blocks.length());
        result.put("lines", lines);
        result.put("blocks", blocks);
        result.put("role", "ocr");
        result.put("target", "region-ocr");
        result.put("region", boundsView(crop));
        return result;
    }

    @Override
    protected void onServiceConnected() {
        instance = this;
        super.onServiceConnected();
        ControlAccessibilityEngine.attach(controlHost);
        handler.post(syncImeBoundsRunnable);
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        if (event == null) return;
        int type = event.getEventType();
        if (type == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
            CharSequence pkg = event.getPackageName();
            if (pkg != null && pkg.length() > 0 && isEventOnDefaultDisplay(event)) {
                String pkgStr = pkg.toString();
                String clsStr = event.getClassName() == null ? "" : event.getClassName().toString();
                latestForegroundPackage = pkgStr;
                AndroidControlExecutor.notifyMainForegroundAsync(pkgStr);
                ai.astmora.workbench.launcher.AstmoraLauncherController
                        .redirectOemStockLauncherIfPreferred(this, pkgStr, clsStr);
            }
        }
        if (type == AccessibilityEvent.TYPE_WINDOWS_CHANGED
                || type == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
            handler.removeCallbacks(syncImeBoundsRunnable);
            handler.postDelayed(syncImeBoundsRunnable, 60L);
        }
    }

    private boolean isEventOnDefaultDisplay(AccessibilityEvent event) {
        if (event == null) return false;
        if (Build.VERSION.SDK_INT >= 33) {
            int wid = event.getWindowId();
            if (wid >= 0) {
                try {
                    SparseArray<List<AccessibilityWindowInfo>> byDisplay = getWindowsOnAllDisplays();
                    if (byDisplay != null) {
                        List<AccessibilityWindowInfo> mainWins = byDisplay.get(Display.DEFAULT_DISPLAY);
                        if (mainWins != null) {
                            for (AccessibilityWindowInfo w : mainWins) {
                                if (w != null && w.getId() == wid) {
                                    return true;
                                }
                            }
                            return false;
                        }
                    }
                } catch (Throwable ignored) {
                }
            }
        }
        AccessibilityNodeInfo src = event.getSource();
        if (src != null) {
            try {
                AccessibilityWindowInfo w = src.getWindow();
                if (w != null && Build.VERSION.SDK_INT >= 30) {
                    return w.getDisplayId() == Display.DEFAULT_DISPLAY;
                }
            } catch (Throwable ignored) {
            } finally {
                try {
                    src.recycle();
                } catch (Throwable ignored) {
                }
            }
        }
        return true;
    }

    private void syncImeWindowBounds() {
        int imeTop = 0;
        Rect bounds = new Rect();
        for (AccessibilityWindowInfo window : pointerWindows()) {
            if (window == null || window.getType() != AccessibilityWindowInfo.TYPE_INPUT_METHOD) continue;
            window.getBoundsInScreen(bounds);
            if (!bounds.isEmpty() && bounds.height() > 0 && bounds.top > 0) {
                imeTop = imeTop == 0 ? bounds.top : Math.min(imeTop, bounds.top);
            }
        }
        AstmoraOverlayService.notifyAccessibilityImeTop(imeTop);
    }

    @Override
    public void onInterrupt() {}

    @Override
    public boolean onUnbind(Intent intent) {
        ControlAccessibilityEngine.detach(controlHost);
        if (instance == this) instance = null;
        return super.onUnbind(intent);
    }

    @Override
    public void onDestroy() {
        handler.removeCallbacks(syncImeBoundsRunnable);
        AstmoraOverlayService.notifyAccessibilityImeTop(0);
        ControlAccessibilityEngine.detach(controlHost);
        if (instance == this) instance = null;
        super.onDestroy();
    }

    private static boolean actionable(AccessibilityNodeInfo node) {
        return node.isClickable() || node.isLongClickable() || node.isEditable()
            || node.isScrollable() || node.isCheckable();
    }

    private static String nodeLabel(AccessibilityNodeInfo node) {
        String text = shortText(node.getText());
        if (text.length() > 0) return text;
        String description = shortText(node.getContentDescription());
        if (description.length() > 0) return description;
        if (Build.VERSION.SDK_INT >= 26) {
            String hint = shortText(node.getHintText());
            if (hint.length() > 0) return hint;
        }
        return "";
    }

    private static String nearestText(AccessibilityNodeInfo root, int x, int y) {
        if (root == null) return "";
        ArrayDeque<AccessibilityNodeInfo> queue = new ArrayDeque<>();
        queue.add(root);
        String best = "";
        long bestDistance = Long.MAX_VALUE;
        int visited = 0;
        while (!queue.isEmpty() && visited < 200) {
            AccessibilityNodeInfo node = queue.poll();
            if (node == null) continue;
            visited += 1;
            String label = nodeLabel(node);
            if (!label.isEmpty()) {
                Rect bounds = new Rect();
                node.getBoundsInScreen(bounds);
                if (!bounds.isEmpty()) {
                    long dx = (long) bounds.centerX() - x;
                    long dy = (long) bounds.centerY() - y;
                    long distance = dx * dx + dy * dy;
                    if (distance < bestDistance) {
                        bestDistance = distance;
                        best = label;
                    }
                }
            }
            for (int child = 0; child < node.getChildCount(); child += 1) {
                AccessibilityNodeInfo childNode = node.getChild(child);
                if (childNode != null) queue.add(childNode);
            }
        }
        return best;
    }

    private static String role(AccessibilityNodeInfo node) {
        CharSequence raw = node.getClassName();
        String value = raw == null ? "" : raw.toString();
        int dot = value.lastIndexOf('.');
        if (dot >= 0 && dot + 1 < value.length()) value = value.substring(dot + 1);
        value = value.toLowerCase(Locale.US);
        if (value.contains("button")) return "button";
        if (value.contains("edit")) return "input";
        if (value.contains("checkbox") || value.contains("switch")) return "switch";
        if (value.contains("image")) return "image";
        if (value.contains("scroll") || value.contains("recycler") || value.contains("list")) return "list";
        if (value.contains("web")) return "web";
        return value.isEmpty() ? "unknown" : value;
    }

    private static JSONObject boundsView(Rect bounds) {
        JSONObject value = new JSONObject();
        value.put("left", bounds.left);
        value.put("top", bounds.top);
        value.put("width", bounds.width());
        value.put("height", bounds.height());
        return value;
    }

    private static JSONObject point(int x, int y) {
        JSONObject value = new JSONObject();
        value.put("x", x);
        value.put("y", y);
        return value;
    }

    private static String shortText(CharSequence value) {
        if (value == null) return "";
        String text = value.toString();
        return text.length() > 120 ? text.substring(0, 120) : text;
    }
}
