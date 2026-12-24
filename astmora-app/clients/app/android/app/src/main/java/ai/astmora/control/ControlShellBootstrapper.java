package ai.astmora.control;

import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.util.Log;
import java.io.File;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import moe.shizuku.server.IRemoteProcess;
import moe.shizuku.server.IShizukuService;
import org.json.JSONObject;
import rikka.shizuku.Shizuku;

/**
 * 免电脑自动拉起 `AstmoraShellHostMain`（UID 2000 无感免录屏 + 平行虚拟屏引擎，端口 46566）：
 * 1. 优先通过 Shizuku（免 Root，无线调试授权）；
 * 2. 其次通过 Root `su` 降权至 UID 2000（完整 shell 附加组 `inet/input/sdcard_rw`），适配 Magisk/APatch/KernelSU。
 */
public final class ControlShellBootstrapper {
    private static final String TAG = "AstmoraShellBoot";
    public static final int SHELL_LOOPBACK_PORT = AstmoraShellHostMain.SHELL_LOOPBACK_PORT;
    private static final int REQ_SHIZUKU_PERMISSION = 4301;
    private static final long STATUS_CACHE_TTL_MS = 1200L;
    private static final long AUTO_RETRY_COOLDOWN_MS = 15_000L;
    private static final long ROOT_DENIED_COOLDOWN_MS = 120_000L;

    private static final Object BOOT_LOCK = new Object();
    private static final AtomicBoolean LISTENERS_READY = new AtomicBoolean(false);
    private static final AtomicBoolean AUTO_RUNNING = new AtomicBoolean(false);
    private static final Handler MAIN_HANDLER = new Handler(Looper.getMainLooper());

    private static volatile long lastCheckMs = 0L;
    private static volatile boolean cachedRunning = false;
    private static volatile long lastAutoAttemptMs = 0L;
    private static volatile long lastRootDeniedMs = 0L;
    private static volatile String lastMethod = "";
    private static volatile String lastError = "";

    private ControlShellBootstrapper() {}

    public static void initListeners(Context context) {
        if (context == null) return;
        Context appCtx = context.getApplicationContext();
        if (!LISTENERS_READY.compareAndSet(false, true)) return;
        try {
            Shizuku.addBinderReceivedListenerSticky(() -> {
                if (isShizukuGranted()) {
                    tryAutoStartAsync(appCtx, "shizuku_binder", true);
                }
            });
            Shizuku.addRequestPermissionResultListener((requestCode, grantResult) -> {
                if (requestCode == REQ_SHIZUKU_PERMISSION
                        && grantResult == PackageManager.PERMISSION_GRANTED) {
                    tryAutoStartAsync(appCtx, "shizuku_granted", true);
                }
            });
        } catch (Throwable t) {
            Log.w(TAG, "Register Shizuku listeners skipped: " + t.getMessage());
        }
    }

    public static boolean isShellRunning() {
        boolean alive = probeShellPort(180);
        cachedRunning = alive;
        lastCheckMs = System.currentTimeMillis();
        return alive;
    }

    public static boolean isShellRunningCached() {
        long now = System.currentTimeMillis();
        if ((now - lastCheckMs) < STATUS_CACHE_TTL_MS) {
            return cachedRunning;
        }
        return isShellRunning();
    }

    public static boolean isShizukuAvailable() {
        try {
            return Shizuku.pingBinder();
        } catch (Throwable ignored) {
            return false;
        }
    }

    public static boolean isShizukuGranted() {
        try {
            if (!Shizuku.pingBinder() || Shizuku.isPreV11()) {
                return false;
            }
            return Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED;
        } catch (Throwable ignored) {
            return false;
        }
    }

    public static boolean isRootBinaryDetected() {
        return findSuBinary() != null;
    }

    public static void tryAutoStartAsync(Context context, String reason) {
        tryAutoStartAsync(context, reason, false);
    }

    public static void tryAutoStartAsync(Context context, String reason, boolean force) {
        if (context == null) return;
        Context appCtx = context.getApplicationContext();
        initListeners(appCtx);
        long now = System.currentTimeMillis();
        if (!force && (now - lastAutoAttemptMs) < AUTO_RETRY_COOLDOWN_MS) {
            return;
        }
        if (!AUTO_RUNNING.compareAndSet(false, true)) {
            return;
        }
        lastAutoAttemptMs = now;
        Thread t = new Thread(() -> {
            try {
                if (isShellRunning()) return;
                if (!isShizukuGranted() && !isRootBinaryDetected()) return;
                Log.i(TAG, "Auto-boosting AstmoraShellHostMain (reason=" + reason + ")");
                ensureStartedBlocking(appCtx, false, 2800L);
            } catch (Throwable err) {
                Log.w(TAG, "Auto-boost failed (" + reason + "): " + err.getMessage());
            } finally {
                AUTO_RUNNING.set(false);
            }
        }, "astmora-shell-boot");
        t.setDaemon(true);
        t.start();
    }

    public static JSONObject ensureStartedBlocking(
            Context context, boolean allowInteractivePrompt, long waitMs) {
        JSONObject out = new JSONObject();
        try {
            if (context == null) {
                return out.put("ok", false).put("running", false).put("error", "missing_context");
            }
            Context appCtx = context.getApplicationContext();
            initListeners(appCtx);

            synchronized (BOOT_LOCK) {
                boolean shizukuAvail = isShizukuAvailable();
                boolean shizukuGranted = isShizukuGranted();
                boolean rootAvail = isRootBinaryDetected();

                if (isShellRunning()) {
                    lastError = "";
                    if (lastMethod.isEmpty()) lastMethod = "running";
                    return out.put("ok", true)
                            .put("running", true)
                            .put("method", lastMethod)
                            .put("shizuku_available", shizukuAvail)
                            .put("shizuku_granted", shizukuGranted)
                            .put("root_detected", rootAvail)
                            .put("message", "Astmora Shell 免弹窗特权引擎已在运行中");
                }

                String apkPath = resolveApkPath(appCtx);
                String pkg = appCtx.getPackageName();
                if (apkPath.isEmpty()) {
                    lastError = "无法获取当前 APK 路径";
                    return out.put("ok", false).put("running", false).put("error", lastError);
                }

                String attemptErr = "";
                if (shizukuAvail && shizukuGranted) {
                    String err = launchViaShizuku(pkg, apkPath);
                    if (err == null && waitForShellReady(waitMs)) {
                        lastMethod = "shizuku";
                        lastError = "";
                        return out.put("ok", true)
                                .put("running", true)
                                .put("method", "shizuku")
                                .put("shizuku_available", true)
                                .put("shizuku_granted", true)
                                .put("root_detected", rootAvail)
                                .put("message", "已通过 Shizuku 启动 Astmora 免弹窗特权引擎");
                    }
                    attemptErr = err != null ? ("Shizuku: " + err) : "Shizuku 启动超时";
                }

                long now = System.currentTimeMillis();
                boolean rootAllowedNow = (rootAvail || allowInteractivePrompt)
                        && (allowInteractivePrompt || (now - lastRootDeniedMs) >= ROOT_DENIED_COOLDOWN_MS);
                if (rootAllowedNow) {
                    String err = launchViaRoot(pkg, apkPath);
                    if (err == null && waitForShellReady(waitMs)) {
                        lastMethod = "root";
                        lastError = "";
                        return out.put("ok", true)
                                .put("running", true)
                                .put("method", "root")
                                .put("shizuku_available", shizukuAvail)
                                .put("shizuku_granted", shizukuGranted)
                                .put("root_detected", true)
                                .put("message", "已通过 Root 自动降权 UID 2000 启动 Astmora 特权引擎");
                    }
                    if (err != null && rootAvail) {
                        if (err.contains("拒绝") || err.contains("denied") || err.contains("exit=")) {
                            lastRootDeniedMs = System.currentTimeMillis();
                        }
                        attemptErr = attemptErr.isEmpty() ? ("Root: " + err) : (attemptErr + "；Root: " + err);
                    } else if (rootAvail) {
                        attemptErr = attemptErr.isEmpty() ? "Root 启动超时" : (attemptErr + "；Root 启动超时");
                    }
                }

                if (allowInteractivePrompt && shizukuAvail && !shizukuGranted) {
                    try {
                        if (!Shizuku.isPreV11()) {
                            MAIN_HANDLER.post(() -> {
                                try {
                                    Shizuku.requestPermission(REQ_SHIZUKU_PERMISSION);
                                } catch (Throwable ignored) {
                                }
                            });
                            return out.put("ok", false)
                                    .put("running", false)
                                    .put("permission_requested", true)
                                    .put("shizuku_available", true)
                                    .put("shizuku_granted", false)
                                    .put("root_detected", rootAvail)
                                    .put("message", "已发起 Shizuku 授权请求，请在弹窗中允许后自动拉起特权引擎");
                        }
                    } catch (Throwable t) {
                        attemptErr = "请求 Shizuku 授权失败: " + t.getMessage();
                    }
                }

                String finalErr = attemptErr.isEmpty()
                        ? "未检测到已授权的 Shizuku 或 Root；请安装并授权 Shizuku，或在 Magisk/APatch/KernelSU 中授予 Astmora Root 权限"
                        : attemptErr;
                lastError = finalErr;
                return out.put("ok", false)
                        .put("running", false)
                        .put("shizuku_available", shizukuAvail)
                        .put("shizuku_granted", shizukuGranted)
                        .put("root_detected", rootAvail)
                        .put("error", finalErr);
            }
        } catch (Throwable t) {
            try {
                out.put("ok", false)
                        .put("running", false)
                        .put("error", t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName());
            } catch (Throwable ignored) {
            }
            return out;
        }
    }

    private static String resolveApkPath(Context ctx) {
        try {
            String src = ctx.getApplicationInfo().sourceDir;
            if (src != null && !src.trim().isEmpty()) {
                return src.trim();
            }
        } catch (Throwable ignored) {
        }
        return "";
    }

    private static String shellSingleQuote(String s) {
        return "'" + s.replace("'", "'\"'\"'") + "'";
    }

    private static String buildLaunchScript(
            String pkg, String apkPath, boolean dropToShellUid, String suBin) {
        String qPkg = shellSingleQuote(pkg);
        String qApk = shellSingleQuote(apkPath);
        String coreCmd = "CLASSPATH=" + qApk
                + " setsid /system/bin/app_process64 /system/bin --nice-name=astmora_shell"
                + " ai.astmora.control.AstmoraShellHostMain </dev/null >/data/local/tmp/astmora-shell.log 2>&1 &";
        StringBuilder sb = new StringBuilder();
        sb.append("cmd deviceidle whitelist +").append(qPkg).append(" >/dev/null 2>&1 || true\n");
        if (dropToShellUid) {
            String qCore = shellSingleQuote(coreCmd);
            String qSu = (suBin != null && !suBin.isEmpty()) ? shellSingleQuote(suBin) : "su";
            sb.append("if [ \"$(id -u)\" = \"0\" ]; then\n");
            sb.append("  ").append(qSu)
                    .append(" -g 2000 -G 1004 -G 1007 -G 1011 -G 1015 -G 1028 -G 3003 -G 3006 2000 -c ")
                    .append(qCore).append(" >/dev/null 2>&1 \\\n");
            sb.append("  || (command -v setpriv >/dev/null 2>&1 && setpriv --reuid=2000 --regid=2000 --groups=1004,1007,1011,1015,1028,3003,3006 sh -c ")
                    .append(qCore).append(" >/dev/null 2>&1) \\\n");
            sb.append("  || ").append(qSu).append(" 2000 -c ").append(qCore).append(" >/dev/null 2>&1 \\\n");
            sb.append("  || ").append(qSu).append(" shell -c ").append(qCore).append(" >/dev/null 2>&1 \\\n");
            sb.append("  || sh -c ").append(qCore).append("\n");
            sb.append("else\n");
            sb.append("  sh -c ").append(qCore).append("\n");
            sb.append("fi\n");
        } else {
            sb.append(coreCmd).append("\n");
        }
        return sb.toString();
    }

    private static String launchViaShizuku(String pkg, String apkPath) {
        IRemoteProcess proc = null;
        try {
            IBinder binder = Shizuku.getBinder();
            if (binder == null || !binder.pingBinder()) {
                return "Shizuku Binder 不可用";
            }
            IShizukuService svc = IShizukuService.Stub.asInterface(binder);
            if (svc == null) {
                return "无法绑定 IShizukuService";
            }
            boolean isRootUid = false;
            try {
                isRootUid = svc.getUid() == 0;
            } catch (Throwable ignored) {
            }
            String script = buildLaunchScript(pkg, apkPath, isRootUid, findSuBinary());
            proc = svc.newProcess(new String[] { "/system/bin/sh", "-c", script }, null, null);
            if (proc == null) {
                return "Shizuku.newProcess 返回空";
            }
            try {
                proc.waitFor();
            } catch (Throwable ignored) {
            }
            return null;
        } catch (Throwable t) {
            return t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
        } finally {
            if (proc != null) {
                try {
                    proc.destroy();
                } catch (Throwable ignored) {
                }
            }
        }
    }

    private static String launchViaRoot(String pkg, String apkPath) {
        String suBin = findSuBinary();
        if (suBin == null) {
            // KernelSU / SukiSU hooks execve("su") directly in kernel even when stat() hides the file.
            suBin = "su";
        }
        Process proc = null;
        try {
            ProcessBuilder pb = new ProcessBuilder(suBin);
            pb.redirectErrorStream(true);
            proc = pb.start();
            String script = "if [ \"$(id -u)\" != \"0\" ]; then exit 13; fi\n"
                    + buildLaunchScript(pkg, apkPath, true, suBin)
                    + "exit 0\n";
            try (OutputStream os = proc.getOutputStream()) {
                os.write(script.getBytes(StandardCharsets.UTF_8));
                os.flush();
            }
            boolean finished = proc.waitFor(5, TimeUnit.SECONDS);
            if (!finished) {
                proc.destroyForcibly();
                return "su 执行超时（可能等待授权弹窗）";
            }
            int code = proc.exitValue();
            if (code != 0) {
                return "Root 未授权或执行失败 (exit=" + code + ")";
            }
            return null;
        } catch (Throwable t) {
            return t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
        } finally {
            if (proc != null) proc.destroy();
        }
    }

    private static String findSuBinary() {
        String[] candidates = {
            "/debug_ramdisk/su",
            "/data/adb/ksu/bin/su",
            "/data/adb/ap/bin/su",
            "/data/adb/magisk/su",
            "/system/bin/su",
            "/system/xbin/su",
            "/sbin/su",
            "/vendor/bin/su",
            "/su/bin/su"
        };
        for (String path : candidates) {
            try {
                File f = new File(path);
                if (f.exists() && f.canExecute()) return path;
            } catch (Throwable ignored) {
            }
        }
        try {
            String envPath = System.getenv("PATH");
            if (envPath != null && !envPath.isEmpty()) {
                for (String dir : envPath.split(":")) {
                    if (dir == null || dir.trim().isEmpty()) continue;
                    File f = new File(dir.trim(), "su");
                    if (f.exists() && f.canExecute()) return f.getAbsolutePath();
                }
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private static boolean waitForShellReady(long maxWaitMs) {
        long deadline = System.currentTimeMillis() + Math.max(800L, maxWaitMs);
        while (System.currentTimeMillis() < deadline) {
            if (isShellRunning()) return true;
            try {
                Thread.sleep(150L);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                break;
            }
        }
        return isShellRunning();
    }

    private static boolean probeShellPort(int timeoutMs) {
        try (Socket s = new Socket()) {
            s.connect(new InetSocketAddress("127.0.0.1", SHELL_LOOPBACK_PORT), timeoutMs);
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }
}
