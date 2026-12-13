package ai.astmora.control;

import android.annotation.SuppressLint;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.PixelFormat;
import android.media.Image;
import android.media.ImageReader;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Base64;
import android.util.Log;
import android.view.Display;
import android.view.Surface;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Astmora 原生特权 Shell 引擎（运行在 UID 2000 `app_process64`，零 JNI 依赖）：
 * - 监听回环 TCP 127.0.0.1:46566 与抽象套接字 `astmora.shell.host`；
 * - 提供免录屏授权弹窗的 TRUSTED 平行虚拟屏（`ImageReader` GPU 抓帧，~10ms 延迟）；
 * - 提供多屏原生 `InputManager` 触控/滑动/滚轮/按键注入、单应用精准静音与物理屏快速截屏。
 */
@SuppressLint("PrivateApi,BlockedPrivateApi,SoonBlockedPrivateApi,DiscouragedPrivateApi")
public final class AstmoraShellHostMain {
    private static final String TAG = "AstmoraControlShell";
    public static final String CONTROL_SOCKET = "astmora.shell.host";
    public static final int SHELL_LOOPBACK_PORT = 46566;
    // Match native physical resolution up to 3200px (e.g. 1440x3200 @ 560dpi) so apps that cache
    // default-display DisplayMetrics/density (TikTok, Douyin, WeChat) or OEM secondary-display
    // scalers (HyperOS/ColorOS) NEVER render at 200% over-zoomed DPI. Hardware H.264 streaming
    // and JPEG screenshots still downscale cleanly to the viewer's requested maxEdge.
    private static final int VIRTUAL_MAX_EDGE = 3200;
    private static final long VIRTUAL_IDLE_TTL_MS = 30L * 60L * 1000L;

    private static volatile boolean stopping = false;
    private static volatile ShellInputInjector mainInputInjector = null;
    private static final ConcurrentHashMap<String, AppVirtualSession> appSessions = new ConcurrentHashMap<>();
    private static final ExecutorService rpcPool = Executors.newCachedThreadPool();

    private static final ShellH264Streamer.VirtualDisplayHost VIRTUAL_DISPLAY_HOST =
            new ShellH264Streamer.VirtualDisplayHost() {
                @Override
                public int[] queryVirtualDisplaySpec(int displayId) {
                    AppVirtualSession sess = findVirtualSessionById(displayId);
                    if (sess == null) {
                        return null;
                    }
                    int w = sess.currentWidth;
                    int h = sess.currentHeight;
                    int dpi = sess.currentDpi;
                    ShellDisplayControl.DisplaySpec live = ShellDisplayControl.queryDisplaySpecForId(displayId);
                    if (live != null && live.width > 0 && live.height > 0) {
                        w = live.width;
                        h = live.height;
                        if (live.dpi > 0) {
                            dpi = live.dpi;
                        }
                    }
                    return new int[] { w, h, dpi, sess.resizeGeneration };
                }

                @Override
                public boolean attachVirtualDisplaySurface(int displayId, Surface surface, int width, int height) {
                    AppVirtualSession sess = findVirtualSessionById(displayId);
                    return sess != null && sess.attachStreamSurface(surface);
                }

                @Override
                public void detachVirtualDisplaySurface(int displayId, Surface surface) {
                    AppVirtualSession sess = findVirtualSessionById(displayId);
                    if (sess != null) {
                        sess.detachStreamSurface(surface);
                    }
                }

                @Override
                public void pokeVirtualDisplay(int displayId) {
                    AppVirtualSession sess = findVirtualSessionById(displayId);
                    if (sess != null) {
                        sess.pokeInitialFrame();
                    }
                }

                @Override
                public void touchVirtualDisplay(int displayId) {
                    AppVirtualSession sess = findVirtualSessionById(displayId);
                    if (sess != null) {
                        sess.touchActivity();
                    }
                }
            };

    private static AppVirtualSession findVirtualSessionById(int displayId) {
        if (displayId <= Display.DEFAULT_DISPLAY) {
            return null;
        }
        for (AppVirtualSession s : appSessions.values()) {
            if (s.isAlive() && s.displayId == displayId) {
                return s;
            }
        }
        return null;
    }

    private AstmoraShellHostMain() {}

    public static void main(String[] args) {
        if (args != null && args.length > 0) {
            if ("--stop".equals(args[0])) {
                sendStopSignal();
                return;
            }
            if ("--status".equals(args[0])) {
                System.out.println(isRunning() ? "RUNNING" : "STOPPED");
                return;
            }
        }

        if (isRunning()) {
            Log.i(TAG, "AstmoraShellHostMain already running on :" + SHELL_LOOPBACK_PORT);
            return;
        }

        ShellWorkarounds.apply();
        final Context ctx = ShellWorkarounds.getFakeContext();

        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            stopping = true;
            closeAllVirtualSessions();
            ShellVirtualAudioMuter.unmuteAll();
        }, "astmora-shell-shutdown"));

        LocalServerSocket abstractServer = null;
        ServerSocket tcpServer = null;
        try {
            try {
                abstractServer = new LocalServerSocket(CONTROL_SOCKET);
                final LocalServerSocket absRef = abstractServer;
                Thread absThread = new Thread(() -> acceptAbstractLoop(ctx, absRef), "astmora-shell-abs");
                absThread.setDaemon(true);
                absThread.start();
            } catch (Throwable t) {
                Log.w(TAG, "bind abstract socket failed (non-fatal): " + t.getMessage());
            }

            tcpServer = new ServerSocket();
            tcpServer.setReuseAddress(true);
            tcpServer.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), SHELL_LOOPBACK_PORT), 32);
            Log.i(TAG, "AstmoraShellHostMain listening on 127.0.0.1:" + SHELL_LOOPBACK_PORT);
            System.out.println("ASTMORA_SHELL_READY port=" + SHELL_LOOPBACK_PORT);
            System.out.flush();

            Thread reaper = new Thread(() -> {
                while (!stopping) {
                    sleepQuietly(15_000L);
                    pruneStaleSessions();
                }
            }, "astmora-shell-reaper");
            reaper.setDaemon(true);
            reaper.start();

            while (!stopping) {
                final Socket client = tcpServer.accept();
                rpcPool.execute(() -> handleTcpClient(ctx, client));
            }
        } catch (Throwable t) {
            if (!stopping) {
                Log.e(TAG, "AstmoraShellHostMain fatal error: " + t.getMessage(), t);
            }
        } finally {
            stopping = true;
            closeAllVirtualSessions();
            ShellVirtualAudioMuter.unmuteAll();
            if (tcpServer != null) {
                try {
                    tcpServer.close();
                } catch (Throwable ignored) {
                }
            }
            if (abstractServer != null) {
                try {
                    abstractServer.close();
                } catch (Throwable ignored) {
                }
            }
            rpcPool.shutdownNow();
        }
    }

    private static void acceptAbstractLoop(Context ctx, LocalServerSocket server) {
        while (!stopping) {
            try {
                LocalSocket sock = server.accept();
                rpcPool.execute(() -> {
                    try (LocalSocket s = sock) {
                        handleStreamSession(ctx, s.getInputStream(), s.getOutputStream());
                    } catch (Throwable ignored) {
                    }
                });
            } catch (Throwable t) {
                if (!stopping) {
                    sleepQuietly(120L);
                }
            }
        }
    }

    private static void handleTcpClient(Context ctx, Socket socket) {
        try (Socket s = socket) {
            s.setTcpNoDelay(true);
            s.setSoTimeout(15_000);
            BufferedReader br = new BufferedReader(new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            String line = br.readLine();
            if (line == null) {
                return;
            }
            String trimmed = line.trim();
            if (trimmed.equals("STREAM") || trimmed.startsWith("STREAM ")) {
                s.setSoTimeout(0);
                String paramsJson = trimmed.length() > 6 ? trimmed.substring(6).trim() : "{}";
                ShellH264Streamer.runSession(
                        ctx,
                        paramsJson,
                        br,
                        s.getOutputStream(),
                        (displayId, payload, physW, physH) ->
                                handleStreamFastInput(ctx, displayId, payload, physW, physH),
                        VIRTUAL_DISPLAY_HOST);
                return;
            }
            String resp = dispatchControlLine(ctx, trimmed);
            OutputStream out = s.getOutputStream();
            out.write((resp.replace('\n', ' ').replace('\r', ' ') + "\n").getBytes(StandardCharsets.UTF_8));
            out.flush();
        } catch (Throwable ignored) {
        }
    }

    private static void handleStreamSession(Context ctx, InputStream in, OutputStream out) throws Exception {
        BufferedReader br = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8));
        String line = br.readLine();
        if (line == null) {
            return;
        }
        String trimmed = line.trim();
        if (trimmed.equals("STREAM") || trimmed.startsWith("STREAM ")) {
            String paramsJson = trimmed.length() > 6 ? trimmed.substring(6).trim() : "{}";
            ShellH264Streamer.runSession(
                    ctx,
                    paramsJson,
                    br,
                    out,
                    (displayId, payload, physW, physH) ->
                            handleStreamFastInput(ctx, displayId, payload, physW, physH),
                    VIRTUAL_DISPLAY_HOST);
            return;
        }
        String resp = dispatchControlLine(ctx, trimmed);
        out.write((resp.replace('\n', ' ').replace('\r', ' ') + "\n").getBytes(StandardCharsets.UTF_8));
        out.flush();
    }

    private static String dispatchControlLine(Context ctx, String trimmed) {
        if ("PING".equals(trimmed)) {
            return "PONG";
        } else if ("STOP".equals(trimmed)) {
            stopping = true;
            ShellH264Streamer.stopActiveIfAny();
            return "{\"ok\":true,\"stopping\":true}";
        } else if (trimmed.startsWith("RPC ")) {
            return handleRpc(ctx, trimmed.substring(4).trim());
        } else if (trimmed.startsWith("{")) {
            return handleRpc(ctx, trimmed);
        } else {
            return errJson("不支持的协议命令");
        }
    }

    private static void handleStreamFastInput(
            Context ctx, int streamDisplayId, JSONObject payload, int physW, int physH) {
        try {
            String op = payload.optString("operation", payload.optString("action", "")).trim().toLowerCase();
            if (op.isEmpty()) return;
            int targetDid = payload.optInt("displayId", payload.optInt("display_id", streamDisplayId));
            if (targetDid < Display.DEFAULT_DISPLAY) {
                targetDid = Display.DEFAULT_DISPLAY;
            }
            if (!payload.has("displayId") && !payload.has("display_id") && targetDid > Display.DEFAULT_DISPLAY) {
                payload.put("displayId", targetDid);
            }

            ShellInputInjector injector;
            int w = physW;
            int h = physH;
            if (targetDid > Display.DEFAULT_DISPLAY) {
                AppVirtualSession sess = findVirtualSessionById(targetDid);
                if (sess == null) {
                    return;
                }
                sess.touchActivity();
                injector = sess.getOrCreateInjector(ctx);
                if (w <= 0 || h <= 0) {
                    w = sess.currentWidth;
                    h = sess.currentHeight;
                }
            } else {
                if (mainInputInjector == null) {
                    mainInputInjector = new ShellInputInjector(ctx, Display.DEFAULT_DISPLAY);
                }
                injector = mainInputInjector;
            }

            if ("touch_down".equals(op) || "down".equals(op)) {
                int x = payload.optInt("x", -1);
                int y = payload.optInt("y", -1);
                if (x >= 0 && y >= 0) {
                    injector.dispatchAction(new int[] { 4, x, y, 0, 0, 0, 0 }, w, h);
                }
                return;
            }
            if ("touch_move".equals(op) || "move".equals(op)) {
                int x = payload.optInt("x", -1);
                int y = payload.optInt("y", -1);
                if (x >= 0 && y >= 0) {
                    injector.dispatchAction(new int[] { 5, x, y, 0, 0, 0, 0 }, w, h);
                }
                return;
            }
            if ("touch_up".equals(op) || "up".equals(op)) {
                int x = payload.optInt("x", -1);
                int y = payload.optInt("y", -1);
                if (x >= 0 && y >= 0) {
                    injector.dispatchAction(new int[] { 6, x, y, 0, 0, 0, 0 }, w, h);
                }
                return;
            }
            if ("touch_cancel".equals(op) || "cancel".equals(op) || "reset".equals(op)) {
                injector.dispatchAction(new int[] { 7, 0, 0, 0, 0, 0, 0 }, w, h);
                return;
            }
            if ("wheel".equals(op)) {
                int x = payload.optInt("x", w / 2);
                int y = payload.optInt("y", h / 2);
                int dy = payload.optInt("dy", payload.optInt("delta", 0));
                if (dy != 0) {
                    injector.dispatchAction(new int[] { 8, x, y, dy, 0, 0, 0 }, w, h);
                }
                return;
            }
            if ("pinch".equals(op)) {
                int x = payload.optInt("x", w / 2);
                int y = payload.optInt("y", h / 2);
                int delta = payload.optInt("delta", payload.optInt("dy", 0));
                if (delta != 0) {
                    injector.dispatchAction(new int[] { 10, x, y, delta, 0, 0, 0 }, w, h);
                }
                return;
            }
            handleShellInput(ctx, payload);
        } catch (Throwable t) {
            Log.w(TAG, "fast stream input failed (d" + streamDisplayId + "): " + t.getMessage());
        }
    }

    private static String handleRpc(Context ctx, String rawJson) {
        try {
            JSONObject req = new JSONObject(rawJson);
            String cmd = req.optString("cmd", "").trim();
            JSONObject args = req.optJSONObject("arguments");
            if (args == null) {
                args = req;
            }
            switch (cmd) {
                case "shell.status":
                    return buildShellStatusJson();
                case "shell.apps":
                case "android.apps":
                case "list_apps":
                    return ShellAppManager.listLaunchableAppsJson(ctx);
                case "shell.screencap":
                    return handleShellScreencap(args);
                case "shell.input":
                    return handleShellInput(ctx, args);
                case "virtual.open":
                    return openVirtualSession(ctx, args);
                case "virtual.list":
                    return listVirtualSessionsJson();
                case "virtual.show":
                    return showVirtualSessionOnMain(ctx, args);
                case "virtual.close":
                    return closeVirtualSessions(ctx, args);
                case "virtual.close_if_main_foreground":
                    return closeVirtualIfMainForeground(args);
                case "virtual.resize":
                    return resizeVirtualSession(ctx, args);
                case "virtual.mute":
                    return setVirtualSessionMute(ctx, args);
                default:
                    return errJson("不支持的控制命令: " + cmd);
            }
        } catch (Throwable t) {
            String msg = t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
            return errJson("RPC 执行失败: " + msg);
        }
    }

    private static String openVirtualSession(Context ctx, JSONObject args) throws Exception {
        pruneStaleSessions();
        String query = args.optString("app",
                args.optString("pkg",
                        args.optString("package",
                                args.optString("label", "")))).trim();
        String pkg = "";
        int preferredTaskId = -1;
        if (query.isEmpty() || "current".equalsIgnoreCase(query) || "foreground".equalsIgnoreCase(query)) {
            ShellAppManager.TaskSnapshot top = ShellAppManager.findTopForegroundTaskOnDefaultDisplay(ctx);
            if (top != null && top.pkg != null && !top.pkg.isEmpty()) {
                pkg = top.pkg;
                preferredTaskId = top.taskId;
            }
        } else {
            String resolved = ShellAppManager.resolvePackageByNameOrLabel(ctx, query);
            pkg = (resolved != null && !resolved.isEmpty()) ? resolved : query;
        }
        if (pkg.isEmpty()) {
            return errJson("未指定应用包名，且当前主屏无前台应用可迁移");
        }
        String label = ShellAppManager.resolveAppLabel(ctx, pkg);
        boolean wantMuted = args.optBoolean("muted", args.optBoolean("mute", true));

        AppVirtualSession existing = appSessions.get(pkg);
        if (existing != null && existing.isAlive()) {
            existing.touchActivity();
            existing.markLaunchedNow();
            ShellAppManager.ensurePackageOnDisplay(ctx, pkg, existing.displayId);
            if (wantMuted) {
                ShellVirtualAudioMuter.mutePackage(ctx, pkg);
                existing.muted = true;
            } else {
                ShellVirtualAudioMuter.unmutePackage(pkg);
                existing.muted = false;
            }
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("reused", true);
            out.put("pkg", existing.pkg);
            out.put("label", existing.label);
            out.put("displayId", existing.displayId);
            out.put("width", existing.currentWidth);
            out.put("height", existing.currentHeight);
            out.put("muted", existing.muted);
            return out.toString();
        }

        int reqW = args.optInt("width", 0);
        int reqH = args.optInt("height", 0);
        int reqDpi = args.optInt("dpi", 0);
        AppVirtualSession sess = AppVirtualSession.start(ctx, pkg, label, reqW, reqH, reqDpi);
        sess.muted = wantMuted;
        appSessions.put(pkg, sess);

        if (wantMuted) {
            ShellVirtualAudioMuter.mutePackage(ctx, pkg);
        }
        String launchErr = ShellAppManager.launchOrMoveAppToDisplay(ctx, pkg, preferredTaskId, sess.displayId);
        if (launchErr != null) {
            appSessions.remove(pkg, sess);
            ShellVirtualAudioMuter.unmutePackage(pkg);
            sess.requestStopAndJoin();
            return errJson(launchErr);
        }
        sess.markLaunchedNow();
        sess.pokeInitialFrame();

        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("reused", false);
        out.put("pkg", sess.pkg);
        out.put("label", sess.label);
        out.put("displayId", sess.displayId);
        out.put("width", sess.currentWidth);
        out.put("height", sess.currentHeight);
        out.put("muted", sess.muted);
        return out.toString();
    }

    private static String listVirtualSessionsJson() throws Exception {
        pruneStaleSessions();
        JSONArray arr = new JSONArray();
        for (AppVirtualSession s : appSessions.values()) {
            if (!s.isAlive()) {
                continue;
            }
            JSONObject item = new JSONObject();
            item.put("pkg", s.pkg);
            item.put("label", s.label);
            item.put("displayId", s.displayId);
            item.put("width", s.currentWidth);
            item.put("height", s.currentHeight);
            item.put("muted", s.muted);
            item.put("audioMuteActive",
                    ShellVirtualAudioMuter.isMuted(s.pkg) && ShellVirtualAudioMuter.isPolicyActive());
            arr.put(item);
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("sessions", arr);
        out.put("count", arr.length());
        out.put("audioMuteBackend", ShellVirtualAudioMuter.statusSummary());
        return out.toString();
    }

    private static String setVirtualSessionMute(Context ctx, JSONObject args) throws Exception {
        pruneStaleSessions();
        AppVirtualSession target = findVirtualSession(ctx, args);
        if (target == null && appSessions.size() == 1) {
            target = appSessions.values().iterator().next();
        }
        if (target == null) {
            return errJson("未找到匹配的运行中虚拟屏会话");
        }
        boolean muted = args.optBoolean("muted", args.optBoolean("mute", true));
        target.muted = muted;
        boolean applied;
        if (muted) {
            applied = ShellVirtualAudioMuter.mutePackage(ctx, target.pkg);
        } else {
            ShellVirtualAudioMuter.unmutePackage(target.pkg);
            applied = true;
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("pkg", target.pkg);
        out.put("label", target.label);
        out.put("displayId", target.displayId);
        out.put("muted", target.muted);
        out.put("applied", applied);
        return out.toString();
    }

    private static String showVirtualSessionOnMain(Context ctx, JSONObject args) throws Exception {
        pruneStaleSessions();
        AppVirtualSession target = findVirtualSession(ctx, args);
        if (target == null) {
            return errJson("未找到匹配的运行中虚拟屏会话");
        }
        target.touchActivity();
        boolean moved = ShellAppManager.movePackageToDefaultDisplay(target.pkg);
        if (!moved) {
            return errJson("无法将该应用迁回主屏: " + target.pkg);
        }
        ShellVirtualAudioMuter.unmutePackage(target.pkg);
        appSessions.remove(target.pkg, target);
        target.requestStopAndJoin();
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("pkg", target.pkg);
        out.put("label", target.label);
        out.put("displayId", Display.DEFAULT_DISPLAY);
        out.put("virtualClosed", true);
        return out.toString();
    }

    private static String closeVirtualIfMainForeground(JSONObject args) throws Exception {
        pruneStaleSessions();
        String pkg = args.optString("pkg", args.optString("app", "")).trim();
        if (pkg.isEmpty()) {
            return errJson("缺少 pkg 参数");
        }
        AppVirtualSession target = appSessions.get(pkg);
        if (target == null || !target.isAlive() || !target.isPastLaunchGracePeriod()) {
            return new JSONObject().put("ok", true).put("closed", false).toString();
        }
        if (!ShellAppManager.isPackageForegroundOnDefaultDisplay(pkg)) {
            return new JSONObject().put("ok", true).put("closed", false).toString();
        }
        appSessions.remove(target.pkg, target);
        ShellVirtualAudioMuter.unmutePackage(target.pkg);
        target.requestStopAndJoin();
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("closed", true);
        out.put("pkg", target.pkg);
        out.put("displayId", target.displayId);
        return out.toString();
    }

    private static String resizeVirtualSession(Context ctx, JSONObject args) throws Exception {
        pruneStaleSessions();
        AppVirtualSession target = findVirtualSession(ctx, args);
        if (target == null && appSessions.size() == 1) {
            target = appSessions.values().iterator().next();
        }
        if (target == null || !target.isAlive()) {
            return errJson("未找到匹配的运行中虚拟屏会话");
        }
        int reqW = args.optInt("width", 0);
        int reqH = args.optInt("height", 0);
        int reqDpi = args.optInt("dpi", 0);
        if (reqW <= 0 || reqH <= 0) {
            return errJson("缺少合法的 width / height 参数");
        }
        int[] applied = target.resize(reqW, reqH, reqDpi);
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("pkg", target.pkg);
        out.put("label", target.label);
        out.put("displayId", target.displayId);
        out.put("width", applied[0]);
        out.put("height", applied[1]);
        return out.toString();
    }

    private static String closeVirtualSessions(Context ctx, JSONObject args) throws Exception {
        String query = args.optString("app",
                args.optString("pkg",
                        args.optString("package", ""))).trim();
        int displayId = args.optInt("displayId", args.optInt("display_id", -1));
        JSONArray closed = new JSONArray();
        if ("all".equalsIgnoreCase(query) || "*".equals(query)) {
            List<AppVirtualSession> list = new ArrayList<>(appSessions.values());
            for (AppVirtualSession s : list) {
                closed.put(s.pkg);
                ShellVirtualAudioMuter.unmutePackage(s.pkg);
                ShellAppManager.removeTasksOnDisplay(s.displayId);
                s.requestStopAndJoin();
            }
            appSessions.clear();
        } else {
            AppVirtualSession target = findVirtualSession(ctx, args);
            if (target == null) {
                if (query.isEmpty() && displayId <= 0 && appSessions.size() == 1) {
                    target = appSessions.values().iterator().next();
                } else {
                    return errJson("未找到要关闭的虚拟屏会话");
                }
            }
            closed.put(target.pkg);
            appSessions.remove(target.pkg, target);
            ShellVirtualAudioMuter.unmutePackage(target.pkg);
            ShellAppManager.removeTasksOnDisplay(target.displayId);
            target.requestStopAndJoin();
        }
        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("closed", closed);
        return out.toString();
    }

    private static AppVirtualSession findVirtualSession(Context ctx, JSONObject args) {
        int displayId = args.optInt("displayId", args.optInt("display_id", -1));
        if (displayId > 0) {
            for (AppVirtualSession s : appSessions.values()) {
                if (s.isAlive() && s.displayId == displayId) {
                    return s;
                }
            }
        }
        String query = args.optString("app",
                args.optString("pkg",
                        args.optString("package",
                                args.optString("label", "")))).trim();
        if (!query.isEmpty()) {
            try {
                int asDid = Integer.parseInt(query);
                if (asDid > 0) {
                    for (AppVirtualSession s : appSessions.values()) {
                        if (s.isAlive() && s.displayId == asDid) {
                            return s;
                        }
                    }
                }
            } catch (NumberFormatException ignored) {
            }
            AppVirtualSession direct = appSessions.get(query);
            if (direct != null && direct.isAlive()) {
                return direct;
            }
            String resolved = ShellAppManager.resolvePackageByNameOrLabel(ctx, query);
            if (resolved != null) {
                AppVirtualSession byRes = appSessions.get(resolved);
                if (byRes != null && byRes.isAlive()) {
                    return byRes;
                }
            }
            for (AppVirtualSession s : appSessions.values()) {
                if (s.isAlive() && s.label.equalsIgnoreCase(query)) {
                    return s;
                }
            }
        }
        return null;
    }

    private static String buildShellStatusJson() throws Exception {
        pruneStaleSessions();
        ShellDisplayControl.DisplaySpec spec = ShellDisplayControl.queryDisplaySpec();
        JSONObject disp = new JSONObject();
        disp.put("width", spec.width);
        disp.put("height", spec.height);
        disp.put("dpi", spec.dpi);
        disp.put("rotation", spec.rotation);

        JSONArray vds = new JSONArray();
        for (AppVirtualSession s : appSessions.values()) {
            if (!s.isAlive()) continue;
            JSONObject item = new JSONObject();
            item.put("pkg", s.pkg);
            item.put("label", s.label);
            item.put("displayId", s.displayId);
            item.put("width", s.currentWidth);
            item.put("height", s.currentHeight);
            item.put("muted", s.muted);
            vds.put(item);
        }

        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("shellPrivileged", true);
        out.put("screenBlanked", ShellDisplayControl.isScreenBlanked());
        out.put("interactive", ShellDisplayControl.isInteractive());
        out.put("display", disp);
        out.put("virtualDisplays", vds);
        return out.toString();
    }

    private static String handleShellInput(Context ctx, JSONObject args) throws Exception {
        int displayId = args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY));
        String op = args.optString("operation", args.optString("action", "")).trim().toLowerCase();
        if (op.isEmpty()) {
            return errJson("缺少输入动作 operation");
        }
        if ("key".equals(op)) {
            op = args.optString("key", "").trim().toLowerCase();
            if (op.isEmpty()) {
                return errJson("缺少按键名 key");
            }
        }

        ShellInputInjector injector;
        int w;
        int h;
        if (displayId > Display.DEFAULT_DISPLAY) {
            AppVirtualSession sess = null;
            for (AppVirtualSession s : appSessions.values()) {
                if (s.isAlive() && s.displayId == displayId) {
                    sess = s;
                    break;
                }
            }
            if (sess == null) {
                return errJson("目标虚拟屏不存在或已关闭: displayId=" + displayId);
            }
            sess.touchActivity();
            injector = sess.getOrCreateInjector(ctx);
            w = sess.currentWidth;
            h = sess.currentHeight;
        } else {
            if (mainInputInjector == null) {
                mainInputInjector = new ShellInputInjector(ctx, Display.DEFAULT_DISPLAY);
            }
            injector = mainInputInjector;
            ShellDisplayControl.DisplaySpec spec = ShellDisplayControl.queryDisplaySpec();
            w = spec.width;
            h = spec.height;
        }

        if ("touch_down".equals(op) || "down".equals(op)) {
            int x = args.optInt("x", -1);
            int y = args.optInt("y", -1);
            if (x < 0 || y < 0) return errJson("touch_down 缺少有效坐标 x/y");
            injector.dispatchAction(new int[] { 4, x, y, 0, 0, 0, 0 }, w, h);
        } else if ("touch_move".equals(op) || "move".equals(op)) {
            int x = args.optInt("x", -1);
            int y = args.optInt("y", -1);
            if (x < 0 || y < 0) return errJson("touch_move 缺少有效坐标 x/y");
            injector.dispatchAction(new int[] { 5, x, y, 0, 0, 0, 0 }, w, h);
        } else if ("touch_up".equals(op) || "up".equals(op)) {
            int x = args.optInt("x", -1);
            int y = args.optInt("y", -1);
            if (x < 0 || y < 0) return errJson("touch_up 缺少有效坐标 x/y");
            injector.dispatchAction(new int[] { 6, x, y, 0, 0, 0, 0 }, w, h);
        } else if ("touch_cancel".equals(op) || "cancel".equals(op) || "reset".equals(op)) {
            injector.dispatchAction(new int[] { 7, 0, 0, 0, 0, 0, 0 }, w, h);
        } else if ("wheel".equals(op)) {
            int x = args.optInt("x", w / 2);
            int y = args.optInt("y", h / 2);
            int dy = args.optInt("dy", args.optInt("delta", 0));
            if (dy != 0) {
                injector.dispatchAction(new int[] { 8, x, y, dy, 0, 0, 0 }, w, h);
            }
        } else if ("pinch".equals(op)) {
            int x = args.optInt("x", w / 2);
            int y = args.optInt("y", h / 2);
            int delta = args.optInt("delta", args.optInt("dy", 0));
            if (delta != 0) {
                injector.dispatchAction(new int[] { 10, x, y, delta, 0, 0, 0 }, w, h);
            }
        } else if ("rotate".equals(op)) {
            ShellDisplayControl.toggleRotationForDisplay(displayId);
        } else if ("toggle_screen_power".equals(op) || "screen_off".equals(op) || "screen_on".equals(op)) {
            boolean targetOn = "screen_on".equals(op)
                    ? true
                    : ("screen_off".equals(op) ? false : ShellDisplayControl.isScreenBlanked());
            boolean changed = ShellDisplayControl.setScreenPowerMode(targetOn);
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("changed", changed);
            out.put("screenBlanked", ShellDisplayControl.isScreenBlanked());
            out.put("displayId", displayId);
            out.put("operation", op);
            return out.toString();
        } else if ("clipboard_get".equals(op)) {
            String clipText = "";
            try {
                ClipboardManager cm = (ClipboardManager) ctx.getSystemService(Context.CLIPBOARD_SERVICE);
                if (cm != null && cm.hasPrimaryClip()) {
                    ClipData clip = cm.getPrimaryClip();
                    if (clip != null && clip.getItemCount() > 0) {
                        CharSequence cs = clip.getItemAt(0).coerceToText(ctx);
                        if (cs != null) {
                            clipText = cs.toString();
                        }
                    }
                }
            } catch (Throwable ignored) {
            }
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("text", clipText);
            return out.toString();
        } else if ("clipboard_set".equals(op)) {
            String text = args.optString("text", "");
            boolean pasteAfter = args.optBoolean("paste", false);
            try {
                ClipboardManager cm = (ClipboardManager) ctx.getSystemService(Context.CLIPBOARD_SERVICE);
                if (cm != null) {
                    cm.setPrimaryClip(ClipData.newPlainText("AstmoraControl", text));
                    if (pasteAfter) {
                        sleepQuietly(60L);
                        injector.pressNamedKey("paste");
                    }
                }
            } catch (Throwable ignored) {
            }
        } else if ("tap".equals(op) || "click".equals(op) || "long_press".equals(op) || "longtap".equals(op)) {
            int x = args.optInt("x", -1);
            int y = args.optInt("y", -1);
            if (x < 0 || y < 0) {
                return errJson("tap 缺少有效坐标 x/y");
            }
            boolean longPress = "long_press".equals(op) || "longtap".equals(op) || args.optBoolean("longPress", false);
            injector.tap(x, y, w, h, longPress);
        } else if ("swipe".equals(op)) {
            int x1 = args.optInt("x1", args.optInt("x", -1));
            int y1 = args.optInt("y1", args.optInt("y", -1));
            int x2 = args.optInt("x2", -1);
            int y2 = args.optInt("y2", -1);
            int dur = args.optInt("durationMs", 280);
            if (x1 < 0 || y1 < 0 || x2 < 0 || y2 < 0) {
                return errJson("swipe 缺少有效坐标");
            }
            injector.swipe(x1, y1, x2, y2, dur, w, h);
        } else if ("scroll".equals(op) || "scrollforward".equals(op) || "scrollbackward".equals(op)) {
            String dir = args.optString("direction", "scrollbackward".equals(op) ? "up" : "down");
            injector.scrollDirection(dir, w, h);
        } else if ("type".equals(op) || "settext".equals(op) || "cleartext".equals(op)) {
            String text = "cleartext".equals(op) ? "" : args.optString("text", "");
            boolean clear = args.optBoolean("clear", "settext".equals(op) || "cleartext".equals(op));
            boolean submit = args.optBoolean("submit", false);
            if (clear) {
                injector.pressNamedKey("select_all");
                sleepQuietly(40L);
                injector.pressNamedKey("del");
                sleepQuietly(40L);
            }
            if (!text.isEmpty()) {
                try {
                    ClipboardManager cm = (ClipboardManager) ctx.getSystemService(Context.CLIPBOARD_SERVICE);
                    if (cm != null) {
                        cm.setPrimaryClip(ClipData.newPlainText("AstmoraControl", text));
                        sleepQuietly(60L);
                    }
                } catch (Throwable ignored) {
                }
                injector.pressNamedKey("paste");
                sleepQuietly(80L);
            }
            if (submit) {
                injector.pressNamedKey("enter");
            }
        } else {
            if (!injector.pressNamedKey(op)) {
                return errJson("不支持的底层输入动作: " + op);
            }
        }

        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("method", "shell_input_manager");
        out.put("displayId", displayId);
        out.put("operation", op);
        return out.toString();
    }

    private static String handleShellScreencap(JSONObject args) throws Exception {
        int displayId = args.optInt("displayId", args.optInt("display_id", Display.DEFAULT_DISPLAY));
        int maxEdge = Math.max(240, Math.min(2400, args.optInt("maxLongEdge", args.optInt("max_long_edge", 960))));
        int quality = Math.max(20, Math.min(95, args.optInt("quality", 68)));

        Bitmap bmp;
        int screenW;
        int screenH;

        if (displayId > Display.DEFAULT_DISPLAY) {
            AppVirtualSession sess = null;
            for (AppVirtualSession s : appSessions.values()) {
                if (s.isAlive() && s.displayId == displayId) {
                    sess = s;
                    break;
                }
            }
            if (sess == null) {
                return errJson("目标虚拟屏不存在或已关闭: displayId=" + displayId);
            }
            sess.touchActivity();
            screenW = sess.currentWidth;
            screenH = sess.currentHeight;
            bmp = sess.captureFrame(maxEdge, 3500L);
            if (bmp == null) {
                return errJson("虚拟屏尚未渲染出可用帧");
            }
        } else {
            ShellDisplayControl.DisplaySpec spec = ShellDisplayControl.queryDisplaySpec();
            screenW = spec.width;
            screenH = spec.height;
            bmp = captureDefaultDisplayBitmap(maxEdge);
            if (bmp == null) {
                return errJson("主屏 screencap 截屏失败");
            }
        }

        try {
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            if (!bmp.compress(Bitmap.CompressFormat.JPEG, quality, bos)) {
                return errJson("截图 JPEG 压缩失败");
            }
            String b64 = Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP);
            JSONObject out = new JSONObject();
            out.put("ok", true);
            out.put("displayId", displayId);
            out.put("screenWidth", screenW);
            out.put("screenHeight", screenH);
            out.put("imageWidth", bmp.getWidth());
            out.put("imageHeight", bmp.getHeight());
            out.put("mime", "image/jpeg");
            out.put("imageBase64", b64);
            return out.toString();
        } finally {
            bmp.recycle();
        }
    }

    private static Bitmap captureDisplayViaScreencap(int displayId, int maxEdge) {
        Process p = null;
        try {
            p = displayId > Display.DEFAULT_DISPLAY
                    ? new ProcessBuilder("screencap", "-d", String.valueOf(displayId), "-p").start()
                    : new ProcessBuilder("screencap", "-p").start();
            ByteArrayOutputStream raw = new ByteArrayOutputStream(256 * 1024);
            try (InputStream is = p.getInputStream()) {
                byte[] buf = new byte[32768];
                int n;
                while ((n = is.read(buf)) > 0) {
                    raw.write(buf, 0, n);
                }
            }
            p.waitFor(4, TimeUnit.SECONDS);
            byte[] png = raw.toByteArray();
            if (png.length < 16) return null;
            Bitmap full = BitmapFactory.decodeByteArray(png, 0, png.length);
            if (full == null) return null;
            return scaleBitmapIfNeeded(full, maxEdge);
        } catch (Throwable t) {
            Log.w(TAG, "captureDisplayViaScreencap(d" + displayId + ") failed: " + t.getMessage());
            return null;
        } finally {
            if (p != null) p.destroy();
        }
    }

    private static Bitmap captureDefaultDisplayBitmap(int maxEdge) {
        Bitmap fast = captureDefaultDisplayRaw(maxEdge);
        if (fast != null) {
            return fast;
        }
        Process p = null;
        try {
            p = new ProcessBuilder("screencap", "-p").start();
            ByteArrayOutputStream raw = new ByteArrayOutputStream(256 * 1024);
            try (InputStream is = p.getInputStream()) {
                byte[] buf = new byte[32768];
                int n;
                while ((n = is.read(buf)) > 0) {
                    raw.write(buf, 0, n);
                }
            }
            p.waitFor(5, TimeUnit.SECONDS);
            byte[] png = raw.toByteArray();
            if (png.length < 16) return null;
            Bitmap full = BitmapFactory.decodeByteArray(png, 0, png.length);
            if (full == null) return null;
            return scaleBitmapIfNeeded(full, maxEdge);
        } catch (Throwable t) {
            Log.w(TAG, "captureDefaultDisplayBitmap failed: " + t.getMessage());
            return null;
        } finally {
            if (p != null) p.destroy();
        }
    }

    private static Bitmap captureDefaultDisplayRaw(int maxEdge) {
        Process p = null;
        try {
            p = new ProcessBuilder("screencap").start();
            ByteArrayOutputStream raw = new ByteArrayOutputStream(4 * 1024 * 1024);
            try (InputStream is = p.getInputStream()) {
                byte[] buf = new byte[65536];
                int n;
                while ((n = is.read(buf)) > 0) {
                    raw.write(buf, 0, n);
                }
            }
            p.waitFor(4, TimeUnit.SECONDS);
            byte[] bytes = raw.toByteArray();
            if (bytes.length < 16) return null;
            int fw = readLeInt32(bytes, 0);
            int fh = readLeInt32(bytes, 4);
            int format = readLeInt32(bytes, 8);
            if (format != 1 || fw < 16 || fh < 16 || fw > 8192 || fh > 8192) {
                return null;
            }
            long expectedPixels = (long) fw * (long) fh * 4L;
            int headerLen = (int) (bytes.length - expectedPixels);
            if (headerLen != 12 && headerLen != 16) {
                return null;
            }
            float scale = Math.min(1.0f, maxEdge / (float) Math.max(1, Math.max(fw, fh)));
            int dstW = Math.max(2, Math.round(fw * scale));
            int dstH = Math.max(2, Math.round(fh * scale));
            int[] pixels = new int[dstW * dstH];
            for (int dy = 0; dy < dstH; dy++) {
                int sy = Math.min(fh - 1, (int) ((long) dy * fh / dstH));
                int rowOff = headerLen + sy * fw * 4;
                int dstRow = dy * dstW;
                for (int dx = 0; dx < dstW; dx++) {
                    int sx = Math.min(fw - 1, (int) ((long) dx * fw / dstW));
                    int off = rowOff + sx * 4;
                    int r = bytes[off] & 0xff;
                    int g = bytes[off + 1] & 0xff;
                    int b = bytes[off + 2] & 0xff;
                    pixels[dstRow + dx] = 0xff000000 | (r << 16) | (g << 8) | b;
                }
            }
            Bitmap out = Bitmap.createBitmap(dstW, dstH, Bitmap.Config.ARGB_8888);
            out.setPixels(pixels, 0, dstW, 0, 0, dstW, dstH);
            return out;
        } catch (Throwable ignored) {
            return null;
        } finally {
            if (p != null) p.destroy();
        }
    }

    private static Bitmap scaleBitmapIfNeeded(Bitmap full, int maxEdge) {
        int fw = full.getWidth();
        int fh = full.getHeight();
        float scale = Math.min(1.0f, maxEdge / (float) Math.max(1, Math.max(fw, fh)));
        if (scale >= 0.999f) {
            return full;
        }
        Bitmap scaled = Bitmap.createScaledBitmap(
                full, Math.max(2, Math.round(fw * scale)), Math.max(2, Math.round(fh * scale)), true);
        if (scaled != full) {
            full.recycle();
        }
        return scaled;
    }

    private static int readLeInt32(byte[] b, int off) {
        return (b[off] & 0xff)
                | ((b[off + 1] & 0xff) << 8)
                | ((b[off + 2] & 0xff) << 16)
                | ((b[off + 3] & 0xff) << 24);
    }

    private static int[] computeAlignedDims(int srcW, int srcH, int maxEdge) {
        int safeW = Math.max(320, srcW);
        int safeH = Math.max(320, srcH);
        float scale = Math.min(1.0f, maxEdge / (float) Math.max(safeW, safeH));
        int w = Math.max(320, ((int) Math.round(safeW * scale) / 16) * 16);
        int h = Math.max(320, ((int) Math.round(safeH * scale) / 16) * 16);
        return new int[] { w, h };
    }

    private static int computeScaledDpi(int baseDpi, int curShort, int physShort) {
        int dpi = baseDpi > 0 ? baseDpi : 400;
        if (physShort > 0 && curShort > 0) {
            dpi = Math.round(dpi * (curShort / (float) physShort));
        }
        return Math.max(160, Math.min(640, dpi));
    }

    private static void pruneStaleSessions() {
        long now = System.currentTimeMillis();
        List<AppVirtualSession> toRemove = new ArrayList<>();
        for (AppVirtualSession s : appSessions.values()) {
            if (!s.isAlive() || (now - s.lastActivityMs) >= VIRTUAL_IDLE_TTL_MS) {
                toRemove.add(s);
            }
        }
        for (AppVirtualSession s : toRemove) {
            appSessions.remove(s.pkg, s);
            ShellVirtualAudioMuter.unmutePackage(s.pkg);
            ShellAppManager.removeTasksOnDisplay(s.displayId);
            s.requestStopAndJoin();
        }
    }

    private static void closeAllVirtualSessions() {
        List<AppVirtualSession> all = new ArrayList<>(appSessions.values());
        appSessions.clear();
        for (AppVirtualSession s : all) {
            try {
                ShellVirtualAudioMuter.unmutePackage(s.pkg);
                ShellAppManager.removeTasksOnDisplay(s.displayId);
                s.requestStopAndJoin();
            } catch (Throwable ignored) {
            }
        }
    }

    private static boolean isRunning() {
        try (LocalSocket s = new LocalSocket()) {
            s.connect(new LocalSocketAddress(CONTROL_SOCKET, LocalSocketAddress.Namespace.ABSTRACT));
            return true;
        } catch (Throwable ignored) {
        }
        try (Socket s = new Socket()) {
            s.connect(new InetSocketAddress("127.0.0.1", SHELL_LOOPBACK_PORT), 250);
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static void sendStopSignal() {
        try (Socket s = new Socket()) {
            s.connect(new InetSocketAddress("127.0.0.1", SHELL_LOOPBACK_PORT), 400);
            OutputStream out = s.getOutputStream();
            out.write("STOP\n".getBytes(StandardCharsets.UTF_8));
            out.flush();
        } catch (Throwable ignored) {
        }
    }

    private static String errJson(String msg) {
        try {
            return new JSONObject().put("ok", false).put("error", msg).toString();
        } catch (Throwable t) {
            return "{\"ok\":false,\"error\":\"json_error\"}";
        }
    }

    private static void sleepQuietly(long ms) {
        try {
            Thread.sleep(ms);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }

    private static String shortPkgName(String pkg) {
        if (pkg == null || pkg.isEmpty()) return "app";
        int dot = pkg.lastIndexOf('.');
        String s = dot >= 0 && dot + 1 < pkg.length() ? pkg.substring(dot + 1) : pkg;
        return s.length() > 16 ? s.substring(0, 16) : s;
    }

    /**
     * Pure-Java TRUSTED virtual display backed directly by an `ImageReader` surface (zero JNI).
     * Retains the most recent rendered RGBA frame so `shell.screencap` returns in ~10–15ms.
     */
    private static final class AppVirtualSession {
        final String pkg;
        final String label;
        volatile int displayId = -1;
        volatile int currentWidth;
        volatile int currentHeight;
        volatile int currentDpi;
        volatile boolean muted = true;
        volatile long lastActivityMs = System.currentTimeMillis();
        private volatile long lastLaunchMs = System.currentTimeMillis();
        private volatile boolean alive = true;

        private final Object frameLock = new Object();
        private HandlerThread readerThread;
        private Handler readerHandler;
        private ImageReader imageReader;
        private ShellDisplayControl.AppDisplayHandle displayHandle;
        private Bitmap latestFrame;
        private volatile ShellInputInjector injector;
        private volatile Surface activeStreamSurface;
        volatile int resizeGeneration = 0;
        private volatile boolean pokeFlip = false;

        private AppVirtualSession(String pkg, String label, int width, int height, int dpi) {
            this.pkg = pkg;
            this.label = label;
            this.currentWidth = width;
            this.currentHeight = height;
            this.currentDpi = dpi;
        }

        static AppVirtualSession start(
                Context ctx, String pkg, String label, int reqW, int reqH, int reqDpi) throws Exception {
            ShellDisplayControl.DisplaySpec base = ShellDisplayControl.queryDisplaySpec();
            int rawW = reqW > 0 ? reqW : base.width;
            int rawH = reqH > 0 ? reqH : base.height;
            int[] dims = computeAlignedDims(rawW, rawH, VIRTUAL_MAX_EDGE);
            int dpi = reqDpi > 0
                    ? Math.max(160, Math.min(640, reqDpi))
                    : computeScaledDpi(base.dpi, Math.min(dims[0], dims[1]), Math.min(base.width, base.height));

            AppVirtualSession sess = new AppVirtualSession(pkg, label, dims[0], dims[1], dpi);
            sess.readerThread = new HandlerThread("astmora-vd-" + shortPkgName(pkg));
            sess.readerThread.start();
            sess.readerHandler = new Handler(sess.readerThread.getLooper());
            sess.attachImageReader(dims[0], dims[1]);
            String vdName = "AstmoraApp-" + shortPkgName(pkg);
            sess.displayHandle = ShellDisplayControl.createAppVirtualDisplay(
                    ctx, vdName, dims[0], dims[1], dpi, sess.imageReader.getSurface());
            sess.displayId = sess.displayHandle.displayId;
            return sess;
        }

        private void attachImageReader(int width, int height) {
            ImageReader reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 3);
            reader.setOnImageAvailableListener(r -> drainLatestImage(r, width, height), readerHandler);
            this.imageReader = reader;
        }

        private void drainLatestImage(ImageReader reader, int expectedW, int expectedH) {
            Image img = null;
            try {
                img = reader.acquireLatestImage();
                if (img == null) return;
                Image.Plane[] planes = img.getPlanes();
                if (planes == null || planes.length == 0) return;
                ByteBuffer buffer = planes[0].getBuffer();
                int pixelStride = planes[0].getPixelStride();
                int rowStride = planes[0].getRowStride();
                if (pixelStride <= 0 || rowStride <= 0) return;
                int rowPadding = rowStride - pixelStride * expectedW;
                int strideW = expectedW + rowPadding / pixelStride;
                Bitmap full = Bitmap.createBitmap(strideW, expectedH, Bitmap.Config.ARGB_8888);
                full.copyPixelsFromBuffer(buffer);
                Bitmap cropped;
                if (strideW != expectedW) {
                    cropped = Bitmap.createBitmap(full, 0, 0, expectedW, expectedH);
                    full.recycle();
                } else {
                    cropped = full;
                }
                synchronized (frameLock) {
                    if (latestFrame != null && !latestFrame.isRecycled()) {
                        latestFrame.recycle();
                    }
                    latestFrame = cropped;
                    frameLock.notifyAll();
                }
            } catch (Throwable ignored) {
            } finally {
                if (img != null) {
                    try {
                        img.close();
                    } catch (Throwable ignored) {
                    }
                }
            }
        }

        void pokeInitialFrame() {
            ShellDisplayControl.AppDisplayHandle dh = displayHandle;
            if (dh != null) {
                boolean flip = !pokeFlip;
                pokeFlip = flip;
                int targetDpi = flip ? (currentDpi ^ 1) : currentDpi;
                dh.resize(currentWidth, currentHeight, targetDpi);
            }
        }

        void touchActivity() {
            lastActivityMs = System.currentTimeMillis();
        }

        void markLaunchedNow() {
            lastLaunchMs = System.currentTimeMillis();
        }

        boolean isPastLaunchGracePeriod() {
            return (System.currentTimeMillis() - lastLaunchMs) >= 2_500L;
        }

        boolean isAlive() {
            return alive && !stopping && displayId > Display.DEFAULT_DISPLAY;
        }

        synchronized ShellInputInjector getOrCreateInjector(Context ctx) {
            if (injector == null) {
                injector = new ShellInputInjector(ctx, displayId);
            }
            return injector;
        }

        synchronized boolean attachStreamSurface(Surface surface) {
            if (!isAlive() || displayHandle == null || surface == null) {
                return false;
            }
            touchActivity();
            this.activeStreamSurface = surface;
            displayHandle.setSurface(surface);
            return true;
        }

        synchronized void detachStreamSurface(Surface surface) {
            if (this.activeStreamSurface != surface) {
                return;
            }
            this.activeStreamSurface = null;
            if (isAlive() && displayHandle != null && imageReader != null) {
                try {
                    displayHandle.setSurface(imageReader.getSurface());
                    pokeInitialFrame();
                } catch (Throwable ignored) {
                }
            }
        }

        Bitmap captureFrame(int maxLongEdge, long timeoutMs) {
            touchActivity();
            if (activeStreamSurface != null) {
                Bitmap direct = captureDisplayViaScreencap(displayId, maxLongEdge);
                if (direct != null) {
                    return direct;
                }
            }
            long deadline = System.currentTimeMillis() + Math.max(400L, timeoutMs);
            boolean poked = false;
            synchronized (frameLock) {
                while ((latestFrame == null || latestFrame.isRecycled()) && isAlive()) {
                    long rem = deadline - System.currentTimeMillis();
                    if (rem <= 0) break;
                    if (!poked && rem < timeoutMs - 200L) {
                        poked = true;
                        pokeInitialFrame();
                    }
                    try {
                        frameLock.wait(Math.min(rem, 150L));
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                        break;
                    }
                }
                if (latestFrame == null || latestFrame.isRecycled()) {
                    return null;
                }
                Bitmap copy = latestFrame.copy(Bitmap.Config.ARGB_8888, false);
                return copy != null ? scaleBitmapIfNeeded(copy, maxLongEdge) : null;
            }
        }

        synchronized int[] resize(int reqW, int reqH, int reqDpi) {
            touchActivity();
            int[] dims = computeAlignedDims(reqW, reqH, VIRTUAL_MAX_EDGE);
            int targetW = dims[0];
            int targetH = dims[1];
            ShellDisplayControl.DisplaySpec base = ShellDisplayControl.queryDisplaySpec();
            int nextDpi = reqDpi > 0
                    ? Math.max(160, Math.min(640, reqDpi))
                    : computeScaledDpi(base.dpi, Math.min(targetW, targetH), Math.min(base.width, base.height));
            if (targetW == currentWidth && targetH == currentHeight && nextDpi == currentDpi) {
                return new int[] { currentWidth, currentHeight };
            }
            ImageReader oldReader = this.imageReader;
            this.currentWidth = targetW;
            this.currentHeight = targetH;
            this.currentDpi = nextDpi;
            this.resizeGeneration++;
            attachImageReader(targetW, targetH);
            if (displayHandle != null) {
                if (this.activeStreamSurface == null) {
                    displayHandle.setSurface(this.imageReader.getSurface());
                }
                displayHandle.resize(targetW, targetH, nextDpi);
            }
            if (oldReader != null) {
                try {
                    oldReader.close();
                } catch (Throwable ignored) {
                }
            }
            synchronized (frameLock) {
                if (latestFrame != null && !latestFrame.isRecycled()) {
                    latestFrame.recycle();
                }
                latestFrame = null;
            }
            return new int[] { currentWidth, currentHeight };
        }

        void requestStopAndJoin() {
            alive = false;
            int closedDid = displayId;
            if (closedDid > Display.DEFAULT_DISPLAY) {
                ShellH264Streamer.stopDisplay(closedDid);
            }
            activeStreamSurface = null;
            synchronized (frameLock) {
                frameLock.notifyAll();
                if (latestFrame != null && !latestFrame.isRecycled()) {
                    latestFrame.recycle();
                }
                latestFrame = null;
            }
            ShellDisplayControl.AppDisplayHandle dh = displayHandle;
            displayHandle = null;
            if (dh != null) {
                dh.release();
            }
            ImageReader ir = imageReader;
            imageReader = null;
            if (ir != null) {
                try {
                    ir.close();
                } catch (Throwable ignored) {
                }
            }
            HandlerThread ht = readerThread;
            readerThread = null;
            if (ht != null) {
                ht.quitSafely();
            }
        }
    }
}
