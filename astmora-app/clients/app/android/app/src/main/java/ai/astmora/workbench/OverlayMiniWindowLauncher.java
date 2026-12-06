package ai.astmora.workbench;

import android.app.ActivityOptions;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.text.TextUtils;
import android.util.Log;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.Executor;
import java.util.concurrent.TimeUnit;

/**
 * 半弧应用圈小窗启动器（实证适配 ColorOS 15/16/17 原生浮窗 ZoomWindow + Root 特权通道 + AOSP Freeform 兜底）：
 * 1. 优先尝试进程内反射调用 com.oplus.zoomwindow.OplusZoomWindowManager#startZoomWindow (extra_window_mode=100)
 * 2. 若第三方应用受 OPLUS_COMPONENT_SAFE / com.oppo.permission.safe.PRIVATE 拦截，自动通过 su 0 + app_process
 *    以系统侧边栏身份 (com.coloros.smartsidebar, UID 0) 调起原生 ColorOS 圆角控制栏小窗
 * 3. 若目标应用被标记不支持 ZoomWindow (-91) 或非 ColorOS 设备，依次尝试 am start --windowingMode 100 / 5
 *    与标准 ActivityOptions Freeform (mode=5)，最终平滑回退全屏打开，确保点击 100% 响应。
 */
public final class OverlayMiniWindowLauncher {
    private static final String TAG = "AstmoraMiniWin";

    public static final int OPLUS_WINDOWING_MODE_ZOOM = 100;
    public static final int ANDROID_WINDOWING_MODE_FREEFORM = 5;

    public static final String EXTRA_WINDOW_MODE = "extra_window_mode";
    public static final String EXTRA_SPLASH_SCREEN_STYLE = "android.activity.splashScreenStyle";
    public static final String EXTRA_START_ZOOM_SIDE = "start_zoom_at_other_side";
    public static final String EXTRA_FROM_PACKAGE = "from_package";

    public static final int FLAG_START_DEFAULT_ZOOM_AT_LEFT = 13;
    public static final int FLAG_START_DEFAULT_ZOOM_AT_RIGHT = 14;

    public static final String OPLUS_SIDEBAR_CALLER_PKG = "com.coloros.smartsidebar";
    public static final String ZOOM_RET_PREFIX = "ASTMORA_ZOOM_RET=";

    private OverlayMiniWindowLauncher() {}

    /**
     * Privileged root entry point executed via:
     * su 0 sh -c "CLASSPATH='<apk>' /system/bin/app_process /system/bin ai.astmora.workbench.OverlayMiniWindowLauncher '<pkg>' '<cls>' '<sideFlag>'"
     */
    public static void main(String[] args) {
        if (args == null || args.length < 2) {
            System.out.println(ZOOM_RET_PREFIX + "-2");
            System.exit(2);
            return;
        }
        String pkg = args[0];
        String cls = args[1];
        int sideFlag = 0;
        if (args.length >= 3) {
            try {
                sideFlag = Integer.parseInt(args[2]);
            } catch (NumberFormatException ignored) {
                sideFlag = 0;
            }
        }
        try {
            Intent intent = new Intent(Intent.ACTION_MAIN);
            intent.addCategory(Intent.CATEGORY_LAUNCHER);
            intent.setClassName(pkg, cls);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
            intent.putExtra(EXTRA_FROM_PACKAGE, OPLUS_SIDEBAR_CALLER_PKG);

            Bundle options = buildOplusZoomBundle(sideFlag);
            int ret = invokeOplusStartZoomWindow(intent, options, 0, OPLUS_SIDEBAR_CALLER_PKG);
            System.out.println(ZOOM_RET_PREFIX + ret);
            System.out.flush();
            System.exit(ret >= 0 ? 0 : 3);
        } catch (Throwable error) {
            System.out.println(ZOOM_RET_PREFIX + "-999:" + error.getClass().getSimpleName() + ":" + error.getMessage());
            System.out.flush();
            System.exit(4);
        }
    }

    public static void launchAppInMiniWindowAsync(
        Context context,
        Intent rawIntent,
        String fallbackPackage,
        int screenWidth,
        int screenHeight,
        Executor executor,
        Handler mainHandler
    ) {
        if (context == null) return;
        final Context appContext = context.getApplicationContext();
        Runnable task = () -> launchInternal(
            appContext,
            rawIntent,
            fallbackPackage,
            screenWidth,
            screenHeight,
            mainHandler
        );
        if (executor != null) {
            try {
                executor.execute(task);
                return;
            } catch (Exception ignored) {
                // Fall through to dedicated background thread
            }
        }
        Thread worker = new Thread(task, "astmora-mini-window");
        worker.start();
    }

    private static void launchInternal(
        Context context,
        Intent rawIntent,
        String fallbackPackage,
        int screenWidth,
        int screenHeight,
        Handler mainHandler
    ) {
        Intent resolved = resolveExplicitLaunchIntent(context, rawIntent, fallbackPackage);
        if (resolved == null || resolved.getComponent() == null) {
            postToast(context, mainHandler, "应用暂时无法打开");
            return;
        }
        ComponentName component = resolved.getComponent();
        String pkg = component.getPackageName();
        String cls = component.getClassName();

        boolean oplusRom = isOplusFamily(Build.MANUFACTURER, Build.BRAND) || hasOplusZoomManagerClass();

        // Stage 1: Direct in-process OplusZoomWindowManager reflection (~1ms if caller UID is allowed)
        int directZoomRet = Integer.MIN_VALUE;
        if (oplusRom) {
            try {
                Intent zoomIntent = new Intent(resolved);
                zoomIntent.putExtra(EXTRA_FROM_PACKAGE, context.getPackageName());
                Bundle zoomBundle = buildOplusZoomBundle(0);
                directZoomRet = invokeOplusStartZoomWindow(zoomIntent, zoomBundle, 0, context.getPackageName());
                Log.i(TAG, "Stage1 direct startZoomWindow pkg=" + pkg + " ret=" + directZoomRet);
                if (directZoomRet >= 0) {
                    return;
                }
            } catch (Throwable error) {
                Log.i(TAG, "Stage1 direct startZoomWindow blocked (" + error.getClass().getSimpleName() + "), escalating to root Stage2");
            }
        }

        // Stage 2: Root app_process invoking OplusZoomWindowManager as UID 0 + com.coloros.smartsidebar
        int rootZoomRet = Integer.MIN_VALUE;
        if (oplusRom && directZoomRet != -91) {
            String apkPath = context.getApplicationInfo() != null ? context.getApplicationInfo().sourceDir : "";
            if (!TextUtils.isEmpty(apkPath)) {
                String cmd = buildRootZoomAppProcessCommand(apkPath, pkg, cls, 0);
                StringBuilder out = new StringBuilder();
                int exit = runRootShell(cmd, 3500L, out);
                String text = out.toString();
                rootZoomRet = parseZoomReturnCode(text);
                Log.i(TAG, "Stage2 root OplusZoomWindowManager pkg=" + pkg + " exit=" + exit + " zoomRet=" + rootZoomRet + " out=" + text.trim());
                if (exit == 0 && rootZoomRet >= 0) {
                    return;
                }
            }
        }

        // Stage 3: Root `am start --windowingMode` (100 on ColorOS if Stage 2 binary failed, then 5 Freeform)
        if (oplusRom && rootZoomRet != -91) {
            String zoomAmCmd = buildRootAmStartWindowingCommand(pkg, cls, OPLUS_WINDOWING_MODE_ZOOM);
            StringBuilder zoomAmOut = new StringBuilder();
            int zoomAmExit = runRootShell(zoomAmCmd, 3000L, zoomAmOut);
            if (isAmStartSucceeded(zoomAmExit, zoomAmOut.toString())) {
                Log.i(TAG, "Stage3a root am start mode=100 succeeded pkg=" + pkg);
                return;
            }
        }
        {
            String freeformAmCmd = buildRootAmStartWindowingCommand(pkg, cls, ANDROID_WINDOWING_MODE_FREEFORM);
            StringBuilder freeformAmOut = new StringBuilder();
            int freeformAmExit = runRootShell(freeformAmCmd, 3000L, freeformAmOut);
            if (isAmStartSucceeded(freeformAmExit, freeformAmOut.toString())) {
                Log.i(TAG, "Stage3b root am start mode=5 succeeded pkg=" + pkg);
                return;
            }
        }

        // Stage 4: Non-root standard Android Freeform ActivityOptions (mode=5 + centered bounds), then fullscreen fallback
        if (tryStartStandardFreeformInProcess(context, resolved, screenWidth, screenHeight)) {
            Log.i(TAG, "Stage4 in-process freeform succeeded pkg=" + pkg);
            return;
        }

        mainHandlerPost(mainHandler, () -> {
            try {
                context.startActivity(resolved);
                Toast.makeText(context, "该应用不支持小窗，已全屏打开", Toast.LENGTH_SHORT).show();
            } catch (Exception error) {
                Toast.makeText(context, "应用暂时无法打开", Toast.LENGTH_SHORT).show();
            }
        });
    }

    public static boolean isOplusFamily(String manufacturer, String brand) {
        String m = manufacturer == null ? "" : manufacturer.trim().toLowerCase(Locale.ROOT);
        String b = brand == null ? "" : brand.trim().toLowerCase(Locale.ROOT);
        return m.contains("oppo") || m.contains("oneplus") || m.contains("realme") || m.contains("oplus")
            || b.contains("oppo") || b.contains("oneplus") || b.contains("realme") || b.contains("oplus");
    }

    public static String shellQuoteSingle(String value) {
        String safe = value == null ? "" : value;
        return "'" + safe.replace("'", "'\\''") + "'";
    }

    public static String buildRootZoomAppProcessCommand(
        String apkSourceDir,
        String packageName,
        String className,
        int sideFlag
    ) {
        return "CLASSPATH=" + shellQuoteSingle(apkSourceDir)
            + " /system/bin/app_process /system/bin "
            + OverlayMiniWindowLauncher.class.getName() + " "
            + shellQuoteSingle(packageName) + " "
            + shellQuoteSingle(className) + " "
            + sideFlag;
    }

    public static String buildRootAmStartWindowingCommand(
        String packageName,
        String className,
        int windowingMode
    ) {
        String component = (packageName == null ? "" : packageName) + "/" + (className == null ? "" : className);
        return "am start --user 0 --windowingMode " + windowingMode
            + " -a android.intent.action.MAIN"
            + " -c android.intent.category.LAUNCHER"
            + " -n " + shellQuoteSingle(component);
    }

    public static int parseZoomReturnCode(String output) {
        if (output == null || output.isEmpty()) return Integer.MIN_VALUE;
        int idx = output.indexOf(ZOOM_RET_PREFIX);
        if (idx < 0) return Integer.MIN_VALUE;
        int start = idx + ZOOM_RET_PREFIX.length();
        int end = start;
        while (end < output.length()) {
            char c = output.charAt(end);
            if ((c >= '0' && c <= '9') || (end == start && c == '-')) {
                end++;
            } else {
                break;
            }
        }
        if (end <= start || (end == start + 1 && output.charAt(start) == '-')) {
            return Integer.MIN_VALUE;
        }
        try {
            return Integer.parseInt(output.substring(start, end));
        } catch (NumberFormatException ignored) {
            return Integer.MIN_VALUE;
        }
    }

    public static Rect computeCenteredFreeformBounds(int screenWidth, int screenHeight) {
        int sw = Math.max(360, screenWidth);
        int sh = Math.max(640, screenHeight);
        boolean landscape = sw > sh;
        int winW = Math.round(sw * (landscape ? 0.48f : 0.74f));
        int winH = Math.round(sh * (landscape ? 0.74f : 0.58f));
        int left = Math.max(16, (sw - winW) / 2);
        int top = Math.max(48, Math.round((sh - winH) * 0.42f));
        return new Rect(left, top, left + winW, top + winH);
    }

    private static boolean isAmStartSucceeded(int exitCode, String output) {
        if (exitCode != 0) return false;
        String text = output == null ? "" : output;
        return !text.contains("Error:")
            && !text.contains("Exception")
            && !text.contains("Permission Denial")
            && !text.contains("unable to resolve Intent");
    }

    private static boolean hasOplusZoomManagerClass() {
        try {
            Class.forName("com.oplus.zoomwindow.OplusZoomWindowManager");
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static Bundle buildOplusZoomBundle(int sideFlag) {
        ActivityOptions base = ActivityOptions.makeBasic();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            base.setLaunchDisplayId(0);
        }
        Bundle bundle = base.toBundle();
        if (bundle == null) {
            bundle = new Bundle();
        }
        bundle.putInt(EXTRA_WINDOW_MODE, OPLUS_WINDOWING_MODE_ZOOM);
        bundle.putInt(EXTRA_SPLASH_SCREEN_STYLE, 1);
        if (sideFlag == FLAG_START_DEFAULT_ZOOM_AT_LEFT || sideFlag == FLAG_START_DEFAULT_ZOOM_AT_RIGHT) {
            bundle.putInt(EXTRA_START_ZOOM_SIDE, sideFlag);
        }
        return bundle;
    }

    private static int invokeOplusStartZoomWindow(
        Intent intent,
        Bundle options,
        int userId,
        String callerPkg
    ) throws Exception {
        Class<?> mgrClass = Class.forName("com.oplus.zoomwindow.OplusZoomWindowManager");
        Method getInstance = mgrClass.getMethod("getInstance");
        Object mgr = getInstance.invoke(null);
        Method startZoomWindow = mgrClass.getMethod(
            "startZoomWindow",
            Intent.class,
            Bundle.class,
            int.class,
            String.class
        );
        Object result = startZoomWindow.invoke(mgr, intent, options, userId, callerPkg);
        return (result instanceof Integer) ? (Integer) result : -1;
    }

    private static boolean tryStartStandardFreeformInProcess(
        Context context,
        Intent resolved,
        int screenWidth,
        int screenHeight
    ) {
        try {
            ActivityOptions options = ActivityOptions.makeBasic();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                options.setLaunchDisplayId(0);
            }
            Rect bounds = computeCenteredFreeformBounds(screenWidth, screenHeight);
            options.setLaunchBounds(bounds);
            Method setMode = ActivityOptions.class.getMethod("setLaunchWindowingMode", int.class);
            setMode.invoke(options, ANDROID_WINDOWING_MODE_FREEFORM);
            Intent freeformIntent = new Intent(resolved);
            freeformIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_MULTIPLE_TASK);
            context.startActivity(freeformIntent, options.toBundle());
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static Intent resolveExplicitLaunchIntent(
        Context context,
        Intent rawIntent,
        String fallbackPackage
    ) {
        PackageManager pm = context.getPackageManager();
        Intent candidate = rawIntent != null ? new Intent(rawIntent) : null;
        if (candidate != null && candidate.getComponent() != null) {
            candidate.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
            return candidate;
        }
        String pkg = fallbackPackage;
        if (TextUtils.isEmpty(pkg) && candidate != null) {
            pkg = candidate.getPackage();
        }
        if (candidate != null) {
            ResolveInfo info = pm.resolveActivity(candidate, 0);
            if (info != null && info.activityInfo != null) {
                candidate.setClassName(info.activityInfo.packageName, info.activityInfo.name);
                candidate.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
                return candidate;
            }
        }
        if (!TextUtils.isEmpty(pkg)) {
            Intent byPkg = pm.getLaunchIntentForPackage(pkg);
            if (byPkg != null) {
                if (byPkg.getComponent() == null) {
                    ResolveInfo info = pm.resolveActivity(byPkg, 0);
                    if (info != null && info.activityInfo != null) {
                        byPkg.setClassName(info.activityInfo.packageName, info.activityInfo.name);
                    }
                }
                if (byPkg.getComponent() != null) {
                    byPkg.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
                    return byPkg;
                }
            }
        }
        return candidate;
    }

    private static int runRootShell(String shellCommand, long timeoutMs, StringBuilder output) {
        Process process = null;
        try {
            ProcessBuilder builder = new ProcessBuilder(Arrays.asList("su", "0", "sh", "-c", shellCommand))
                .redirectErrorStream(true);
            process = builder.start();
            final Process procRef = process;
            final ByteArrayOutputStream buffer = new ByteArrayOutputStream();
            Thread reader = new Thread(() -> {
                try (InputStream in = procRef.getInputStream()) {
                    byte[] chunk = new byte[2048];
                    int n;
                    while ((n = in.read(chunk)) >= 0 && buffer.size() < 16384) {
                        buffer.write(chunk, 0, n);
                    }
                } catch (Exception ignored) {
                }
            }, "astmora-miniwin-io");
            reader.start();

            boolean finished = process.waitFor(timeoutMs, TimeUnit.MILLISECONDS);
            if (!finished) {
                process.destroyForcibly();
                return -1;
            }
            reader.join(300L);
            if (output != null) {
                output.append(buffer.toString(StandardCharsets.UTF_8.name()));
            }
            return process.exitValue();
        } catch (Exception error) {
            return -1;
        } finally {
            if (process != null) {
                process.destroy();
            }
        }
    }

    private static void postToast(Context context, Handler mainHandler, String text) {
        mainHandlerPost(mainHandler, () -> Toast.makeText(context, text, Toast.LENGTH_SHORT).show());
    }

    private static void mainHandlerPost(Handler mainHandler, Runnable action) {
        if (mainHandler != null) {
            mainHandler.post(action);
        } else {
            new Handler(android.os.Looper.getMainLooper()).post(action);
        }
    }
}
