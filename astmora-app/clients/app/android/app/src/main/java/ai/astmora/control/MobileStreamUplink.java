package ai.astmora.control;

import ai.astmora.workbench.ControlMediaProjectionService;
import android.content.Context;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Process;
import android.util.Log;
import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.OutputStream;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.NetworkInterface;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Enumeration;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import javax.net.SocketFactory;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.Response;
import okhttp3.WebSocket;
import okhttp3.WebSocketListener;
import okio.ByteString;
import org.json.JSONObject;

/**
 * 手机被控端硬件 H.264 二进制上行桥（连接 `AstmoraShellHostMain :46566` -> 服务端 `/api/control/mobile-uplink/{streamId}`）：
 * - 全程二进制零 Base64 / 零 JSON 帧封装，与主 `/ws` 消息通道彻底隔离，不阻塞聊天与通知；
 * - 内置写缓冲背压保护（`queueSize > 512KB` 时丢弃过期 P 帧并请求 IDR），避免弱网延迟堆积；
 * - 同一条 WebSocket 反向接收 `keyframe`、`config`（动态码率）与 `input`（直通 `ShellInputInjector` 1ms 触控注入）。
 */
public final class MobileStreamUplink {
    private static final String TAG = "AstmoraMobileUplink";
    private static final int SHELL_LOOPBACK_PORT = 46566;
    private static final byte FRAME_TYPE_META = 0x01;
    private static final byte FRAME_TYPE_H264 = 0x02;
    private static final byte FRAME_TYPE_ERROR = 0x03;
    private static final byte FRAME_TYPE_AUDIO = 0x04;
    private static final long MAX_WS_QUEUE_BYTES = 1024L * 1024L;
    private static final long MAX_WS_IDR_QUEUE_BYTES = 2048L * 1024L;
    private static final int H264_HEADER_BYTES = 14;
    private static final int LAN_PROBE_TIMEOUT_MS = 150;
    private static final long LAN_HANDSHAKE_TIMEOUT_MS = 1500L;
    private static final ScheduledExecutorService FALLBACK_SCHEDULER =
            Executors.newSingleThreadScheduledExecutor(r -> {
                Thread t = new Thread(r, "astmora-lan-fallback");
                t.setDaemon(true);
                return t;
            });
    private static final Object WIFI_LOCK_GUARD = new Object();
    private static WifiManager.WifiLock lowLatencyWifiLock;
    private static int lowLatencyWifiRefCount = 0;

    private static void acquireLowLatencyWifiLock(Context context) {
        if (context == null) return;
        synchronized (WIFI_LOCK_GUARD) {
            lowLatencyWifiRefCount++;
            if (lowLatencyWifiLock == null) {
                try {
                    WifiManager wm = (WifiManager) context.getApplicationContext().getSystemService(Context.WIFI_SERVICE);
                    if (wm != null) {
                        int lockMode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q
                                ? WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                                : WifiManager.WIFI_MODE_FULL_HIGH_PERF;
                        lowLatencyWifiLock = wm.createWifiLock(lockMode, "astmora:mobile-stream-low-latency");
                        lowLatencyWifiLock.setReferenceCounted(false);
                    }
                } catch (Throwable ignored) {
                }
            }
            if (lowLatencyWifiLock != null && !lowLatencyWifiLock.isHeld()) {
                try {
                    lowLatencyWifiLock.acquire();
                } catch (Throwable ignored) {
                }
            }
        }
    }

    private static void releaseLowLatencyWifiLock() {
        synchronized (WIFI_LOCK_GUARD) {
            if (lowLatencyWifiRefCount > 0) {
                lowLatencyWifiRefCount--;
            }
            if (lowLatencyWifiRefCount == 0 && lowLatencyWifiLock != null && lowLatencyWifiLock.isHeld()) {
                try {
                    lowLatencyWifiLock.release();
                } catch (Throwable ignored) {
                }
            }
        }
    }

    private static boolean isLoopbackWsUrl(String url) {
        if (url == null) return false;
        try {
            String host = Uri.parse(url).getHost();
            return host != null && ("127.0.0.1".equals(host) || "localhost".equalsIgnoreCase(host) || "::1".equals(host));
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static List<String> collectLocalWifiPrefixes() {
        List<String> prefixes = new ArrayList<>();
        try {
            Enumeration<NetworkInterface> nis = NetworkInterface.getNetworkInterfaces();
            while (nis != null && nis.hasMoreElements()) {
                NetworkInterface ni = nis.nextElement();
                if (!ni.isUp() || ni.isLoopback()) continue;
                String name = ni.getName() != null ? ni.getName().toLowerCase(Locale.ROOT) : "";
                if (name.startsWith("tun") || name.startsWith("rmnet") || name.startsWith("ccmni")) continue;
                Enumeration<InetAddress> addrs = ni.getInetAddresses();
                while (addrs != null && addrs.hasMoreElements()) {
                    InetAddress addr = addrs.nextElement();
                    if (addr instanceof Inet4Address && !addr.isLoopbackAddress() && addr.isSiteLocalAddress()) {
                        String host = addr.getHostAddress();
                        if (host != null) {
                            int dot = host.lastIndexOf('.');
                            if (dot > 0) prefixes.add(host.substring(0, dot + 1));
                        }
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        return prefixes;
    }

    static String probeReachableLanUplinkUrl(List<String> candidates) {
        if (candidates == null || candidates.isEmpty()) return null;
        List<String> localPrefixes = collectLocalWifiPrefixes();
        List<String> ordered = new ArrayList<>(candidates.size());
        // Prioritize candidates sharing a /24 with our active Wi-Fi interface.
        for (String c : candidates) {
            if (c == null || c.trim().isEmpty()) continue;
            try {
                String host = Uri.parse(c.trim()).getHost();
                if (host != null) {
                    boolean sameSlash24 = false;
                    for (String p : localPrefixes) {
                        if (host.startsWith(p)) {
                            sameSlash24 = true;
                            break;
                        }
                    }
                    if (sameSlash24) ordered.add(c.trim());
                }
            } catch (Throwable ignored) {
            }
        }
        for (String c : candidates) {
            if (c != null && !c.trim().isEmpty() && !ordered.contains(c.trim())) {
                ordered.add(c.trim());
            }
        }
        for (String candidate : ordered) {
            try {
                Uri uri = Uri.parse(candidate);
                String host = uri.getHost();
                int port = uri.getPort();
                if (host == null || host.isEmpty()) continue;
                if (port <= 0) port = "wss".equalsIgnoreCase(uri.getScheme()) ? 443 : 80;
                long t0 = System.currentTimeMillis();
                try (Socket probe = new Socket()) {
                    probe.setTcpNoDelay(true);
                    probe.connect(new InetSocketAddress(host, port), LAN_PROBE_TIMEOUT_MS);
                }
                long rtt = System.currentTimeMillis() - t0;
                Log.i(TAG, "direct LAN uplink reachable in " + rtt + "ms: " + host + ":" + port);
                return candidate;
            } catch (Throwable ignored) {
            }
        }
        return null;
    }

    private static long readH264PtsUs(byte[] pkt) {
        if (pkt == null || pkt.length < H264_HEADER_BYTES || pkt[0] != 0x02) {
            return 0L;
        }
        long pts = 0L;
        for (int i = 0; i < 8; i++) {
            pts = (pts << 8) | (pkt[6 + i] & 0xFFL);
        }
        return pts;
    }

    /**
     * Emergency anti-bufferbloat circuit breaker for already-encoded H.264 packets.
     *
     * Unlike pre-encode capture pacers (which can drop a frame before encoding without breaking
     * the GOP), dropping an already-encoded H.264 P-frame forces `waitingForIdr = true` and stalls
     * video until the next IDR. Therefore this pacer must NEVER trip on normal RTT/Wi-Fi jitter or
     * small in-flight counts (3–12 frames); it only trips when un-ACKed frames genuinely pile up
     * across hundreds of milliseconds (real QUIC/TCP bufferbloat).
     */
    static final class FramePacer {
        private final Object lock = new Object();
        private final ArrayDeque<long[]> inFlight = new ArrayDeque<>(64); // [ptsUs, sentAtMs]
        private volatile boolean enabled = false;
        private double smoothedRttMs = 0.0;
        private long lastAckAtMs = 0L;

        static int emergencyLimitForRtt(double rttMs, int fps) {
            double effectiveRtt = rttMs > 0.0 ? rttMs : 60.0;
            double frameMs = 1000.0 / Math.max(15, Math.min(120, fps));
            int bdpFrames = (int) Math.ceil(effectiveRtt / frameMs);
            return Math.max(24, Math.min(48, bdpFrames * 3 + 12));
        }

        boolean allowDelta(int fps) {
            return allowDeltaAt(fps, System.currentTimeMillis());
        }

        boolean allowDeltaAt(int fps, long now) {
            if (!enabled) return true;
            synchronized (lock) {
                pruneStaleLocked(now);
                if (inFlight.isEmpty()) return true;
                double effectiveRtt = smoothedRttMs > 0.0 ? smoothedRttMs : 60.0;
                long[] oldest = inFlight.peekFirst();
                long oldestAgeMs = oldest != null ? Math.max(0L, now - oldest[1]) : 0L;
                if (inFlight.size() >= 12 && lastAckAtMs > 0L) {
                    long ackStallThresh = (long) Math.max(650.0, Math.min(2000.0, effectiveRtt * 4.5));
                    long ageStallThresh = (long) Math.max(700.0, Math.min(2200.0, effectiveRtt * 5.0));
                    if ((now - lastAckAtMs) > ackStallThresh && oldestAgeMs > ageStallThresh) {
                        return false;
                    }
                }
                return inFlight.size() < emergencyLimitForRtt(smoothedRttMs, fps);
            }
        }

        boolean allowIdr(int fps) {
            return allowIdrAt(fps, System.currentTimeMillis());
        }

        boolean allowIdrAt(int fps, long now) {
            if (!enabled) return true;
            synchronized (lock) {
                pruneStaleLocked(now);
                int limit = emergencyLimitForRtt(smoothedRttMs, fps);
                if (inFlight.size() < limit + 8) return true;
                long[] oldest = inFlight.peekFirst();
                return oldest != null && (now - oldest[1]) > 250L;
            }
        }

        void onFrameSent(long ptsUs) {
            onFrameSentAt(ptsUs, System.currentTimeMillis());
        }

        void onFrameSentAt(long ptsUs, long now) {
            if (ptsUs <= 0L) return;
            synchronized (lock) {
                long[] tail = inFlight.peekLast();
                if (tail != null && ptsUs < tail[0]) {
                    inFlight.clear();
                }
                while (inFlight.size() >= 64) {
                    inFlight.pollFirst();
                }
                inFlight.addLast(new long[] { ptsUs, now });
            }
        }

        void onAck(long ackedPtsUs) {
            onAckAt(ackedPtsUs, System.currentTimeMillis());
        }

        void onAckAt(long ackedPtsUs, long now) {
            if (ackedPtsUs <= 0L) return;
            enabled = true;
            synchronized (lock) {
                lastAckAtMs = now;
                long matchedSentMs = -1L;
                while (!inFlight.isEmpty()) {
                    long[] head = inFlight.peekFirst();
                    if (head != null && head[0] <= ackedPtsUs) {
                        inFlight.pollFirst();
                        matchedSentMs = head[1];
                    } else {
                        break;
                    }
                }
                if (matchedSentMs > 0L) {
                    double sample = Math.max(1.0, Math.min(2000.0, (double) (now - matchedSentMs)));
                    smoothedRttMs = smoothedRttMs <= 0.0 ? sample : (smoothedRttMs * 0.75 + sample * 0.25);
                }
            }
        }

        double smoothedRttMs() {
            synchronized (lock) {
                return smoothedRttMs;
            }
        }

        int inFlightCount() {
            synchronized (lock) {
                return inFlight.size();
            }
        }

        private void pruneStaleLocked(long nowMs) {
            while (!inFlight.isEmpty()) {
                long[] head = inFlight.peekFirst();
                if (head != null && (nowMs - head[1]) > 2500L) {
                    inFlight.pollFirst();
                } else {
                    break;
                }
            }
        }
    }

    private static final class TcpNoDelaySocketFactory extends SocketFactory {
        private final SocketFactory delegate = getDefault();

        private static Socket tuned(Socket s) {
            try {
                s.setTcpNoDelay(true);
            } catch (Throwable ignored) {
            }
            return s;
        }

        @Override
        public Socket createSocket() throws IOException {
            return tuned(new Socket());
        }

        @Override
        public Socket createSocket(String host, int port) throws IOException {
            return tuned(delegate.createSocket(host, port));
        }

        @Override
        public Socket createSocket(String host, int port, InetAddress localHost, int localPort) throws IOException {
            return tuned(delegate.createSocket(host, port, localHost, localPort));
        }

        @Override
        public Socket createSocket(InetAddress host, int port) throws IOException {
            return tuned(delegate.createSocket(host, port));
        }

        @Override
        public Socket createSocket(InetAddress address, int port, InetAddress localAddress, int localPort) throws IOException {
            return tuned(delegate.createSocket(address, port, localAddress, localPort));
        }
    }

    private static final OkHttpClient SHARED_CLIENT = new OkHttpClient.Builder()
            .socketFactory(new TcpNoDelaySocketFactory())
            .connectTimeout(5, TimeUnit.SECONDS)
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .pingInterval(15, TimeUnit.SECONDS)
            .build();

    private static final ConcurrentHashMap<String, Session> SESSIONS = new ConcurrentHashMap<>();

    private MobileStreamUplink() {}

    public static JSONObject start(
            Context context,
            String activeBridgeWsUrl,
            String authToken,
            String streamId,
            int fps,
            int bitrateBps,
            int maxEdge) throws Exception {
        return start(context, activeBridgeWsUrl, authToken, streamId, fps, bitrateBps, maxEdge, 0);
    }

    private enum Mode {
        SHELL,
        MEDIA_PROJECTION
    }

    public static JSONObject start(
            Context context,
            String activeBridgeWsUrl,
            String authToken,
            String streamId,
            int fps,
            int bitrateBps,
            int maxEdge,
            int displayId) throws Exception {
        return start(context, activeBridgeWsUrl, authToken, streamId, fps, bitrateBps, maxEdge, displayId, false);
    }

    public static JSONObject start(
            Context context,
            String activeBridgeWsUrl,
            String authToken,
            String streamId,
            int fps,
            int bitrateBps,
            int maxEdge,
            int displayId,
            boolean audioEnabled) throws Exception {
        return start(context, activeBridgeWsUrl, authToken, streamId, fps, bitrateBps, maxEdge, displayId, audioEnabled, null);
    }

    public static JSONObject start(
            Context context,
            String activeBridgeWsUrl,
            String authToken,
            String streamId,
            int fps,
            int bitrateBps,
            int maxEdge,
            int displayId,
            boolean audioEnabled,
            List<String> lanUplinkUrls) throws Exception {
        if (streamId == null || streamId.trim().isEmpty()) {
            return err("缺少 streamId");
        }
        String cleanStreamId = streamId.trim();
        int safeDisplayId = Math.max(0, displayId);

        Mode mode = null;
        if (AndroidControlExecutor.isShellAlive()) {
            mode = Mode.SHELL;
        } else if (safeDisplayId == 0 && ControlMediaProjectionService.isReady()) {
            mode = Mode.MEDIA_PROJECTION;
        } else if (ControlShellBootstrapper.isShizukuGranted() || ControlShellBootstrapper.isRootBinaryDetected()) {
            ControlShellBootstrapper.ensureStartedBlocking(context, false, 1800L);
            if (AndroidControlExecutor.isShellAlive()) {
                mode = Mode.SHELL;
            }
        }
        if (mode == null && safeDisplayId == 0 && ControlMediaProjectionService.isReady()) {
            mode = Mode.MEDIA_PROJECTION;
        }
        if (mode == null) {
            JSONObject out = err("shell_host_unavailable");
            out.put("projectionActive", ControlMediaProjectionService.isReady());
            out.put("projectionAvailable", safeDisplayId == 0);
            out.put("accessibilityConnected", ControlAccessibilityEngine.isConnected());
            String mpErr = ControlMediaProjectionService.lastError();
            if (mpErr != null && !mpErr.isEmpty()) {
                out.put("lastProjectionError", mpErr);
            }
            return out;
        }

        String uplinkUrl = buildUplinkWsUrl(activeBridgeWsUrl, cleanStreamId);
        if (uplinkUrl == null || uplinkUrl.isEmpty()) {
            return err("无法解析上行流地址");
        }

        // Only replace an existing uplink targeting the SAME displayId so main (#0) and
        // parallel virtual displays (#41, #42, ...) can stream H.264 simultaneously.
        List<Session> toReplace = new ArrayList<>();
        for (Session existing : SESSIONS.values()) {
            if (existing.displayId == safeDisplayId || cleanStreamId.equals(existing.streamId)) {
                toReplace.add(existing);
            }
        }
        for (Session old : toReplace) {
            SESSIONS.remove(old.streamId, old);
            old.close();
        }

        Session sess = new Session(
                context != null ? context.getApplicationContext() : null,
                mode,
                cleanStreamId,
                uplinkUrl,
                lanUplinkUrls != null ? new ArrayList<>(lanUplinkUrls) : Collections.emptyList(),
                authToken != null ? authToken.trim() : "",
                Math.max(15, Math.min(120, fps)),
                Math.max(1_000_000, Math.min(32_000_000, bitrateBps)),
                Math.max(720, Math.min(3200, maxEdge)),
                safeDisplayId,
                audioEnabled);
        SESSIONS.put(cleanStreamId, sess);
        sess.open();

        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("streamId", cleanStreamId);
        out.put("displayId", safeDisplayId);
        out.put("virtualH264", true);
        out.put("codec", "h264");
        out.put("backend", mode == Mode.MEDIA_PROJECTION ? "mediaprojection" : "shell");
        return out;
    }

    public static void stop(String streamId) {
        if (streamId == null || streamId.trim().isEmpty()) {
            stopAll();
            return;
        }
        Session removed = SESSIONS.remove(streamId.trim());
        if (removed != null) {
            removed.close();
        }
    }

    public static void stopAll() {
        List<Session> all = new ArrayList<>(SESSIONS.values());
        SESSIONS.clear();
        for (Session s : all) {
            if (s != null) {
                s.close();
            }
        }
    }

    static String buildUplinkWsUrl(String activeBridgeWsUrl, String streamId) {
        if (activeBridgeWsUrl == null || activeBridgeWsUrl.trim().isEmpty()) {
            return null;
        }
        try {
            Uri uri = Uri.parse(activeBridgeWsUrl.trim());
            String scheme = uri.getScheme();
            if ("http".equalsIgnoreCase(scheme)) scheme = "ws";
            else if ("https".equalsIgnoreCase(scheme)) scheme = "wss";
            if (scheme == null || scheme.isEmpty()) scheme = "ws";
            Uri.Builder b = uri.buildUpon()
                    .scheme(scheme)
                    .encodedPath("/api/control/mobile-uplink/" + Uri.encode(streamId));
            return b.build().toString();
        } catch (Throwable t) {
            return null;
        }
    }

    private static JSONObject err(String msg) throws Exception {
        JSONObject obj = new JSONObject();
        obj.put("ok", false);
        obj.put("error", msg);
        return obj;
    }

    private static final class Session {
        private final Context appContext;
        final Mode mode;
        final String streamId;
        final int displayId;
        private final String uplinkUrl;
        private final List<String> lanUplinkUrls;
        private final String authToken;
        private final int fps;
        private final int bitrateBps;
        private final int maxEdge;

        private final AtomicBoolean closed = new AtomicBoolean(false);
        private final AtomicBoolean opened = new AtomicBoolean(false);
        private final AtomicBoolean wifiLockAcquired = new AtomicBoolean(false);
        private final Object shellWriteLock = new Object();
        private volatile WebSocket ws;
        private volatile Socket shellSocket;
        private volatile OutputStream shellOut;
        private volatile ControlMediaProjectionService.StreamHandle mpHandle;
        private volatile boolean desiredAudioEnabled;
        private volatile ExecutorService mpInputExecutor;
        private final FramePacer framePacer = new FramePacer();
        private volatile long lastBackpressureKeyframeMs = 0L;
        private volatile boolean waitingForIdr = false;

        // Touch synthesis state for raw touch_down/move/up clients over MediaProjection + Accessibility
        private boolean touchActive = false;
        private int touchDownX = 0;
        private int touchDownY = 0;
        private int touchLastX = 0;
        private int touchLastY = 0;
        private long touchDownAtMs = 0L;
        private long lastWheelGestureMs = 0L;
        private long lastA11yInputWarnMs = 0L;

        Session(
                Context appContext,
                Mode mode,
                String streamId,
                String uplinkUrl,
                List<String> lanUplinkUrls,
                String authToken,
                int fps,
                int bitrateBps,
                int maxEdge,
                int displayId,
                boolean audioEnabled) {
            this.appContext = appContext;
            this.mode = mode;
            this.streamId = streamId;
            this.uplinkUrl = uplinkUrl;
            this.lanUplinkUrls = lanUplinkUrls != null ? lanUplinkUrls : Collections.emptyList();
            this.authToken = authToken;
            this.fps = fps;
            this.bitrateBps = bitrateBps;
            this.maxEdge = maxEdge;
            this.displayId = displayId;
            this.desiredAudioEnabled = audioEnabled;
        }

        void open() {
            if (wifiLockAcquired.compareAndSet(false, true)) {
                acquireLowLatencyWifiLock(appContext);
            }
            if (isLoopbackWsUrl(uplinkUrl) && !lanUplinkUrls.isEmpty()) {
                Thread dialer = new Thread(() -> {
                    if (closed.get()) return;
                    String directLan = probeReachableLanUplinkUrl(lanUplinkUrls);
                    if (closed.get()) return;
                    if (directLan != null) {
                        connectWebSocket(directLan, true);
                    } else {
                        connectWebSocket(uplinkUrl, false);
                    }
                }, "astmora-lan-dial-" + streamId.substring(0, Math.min(6, streamId.length())));
                dialer.setDaemon(true);
                dialer.start();
            } else {
                connectWebSocket(uplinkUrl, false);
            }
        }

        private void connectWebSocket(String targetUrl, boolean allowFallbackToPrimary) {
            if (closed.get()) return;
            Request.Builder rb = new Request.Builder().url(targetUrl);
            if (!authToken.isEmpty()) {
                rb.header("Authorization", "Bearer " + authToken);
            }
            final AtomicBoolean fallbackTriggered = new AtomicBoolean(false);
            final WebSocket[] holder = new WebSocket[1];
            final ScheduledFuture<?>[] handshakeTimer = new ScheduledFuture<?>[1];
            WebSocket created = SHARED_CLIENT.newWebSocket(rb.build(), new WebSocketListener() {
                @Override
                public void onOpen(WebSocket webSocket, Response response) {
                    ScheduledFuture<?> timer = handshakeTimer[0];
                    if (timer != null) timer.cancel(false);
                    if (closed.get() || fallbackTriggered.get()) {
                        webSocket.close(1000, "already-closed");
                        return;
                    }
                    ws = webSocket;
                    opened.set(true);
                    Log.i(TAG, "uplink ws connected (" + (allowFallbackToPrimary ? "direct-lan" : "bridge") + "): " + targetUrl);
                    if (mode == Mode.MEDIA_PROJECTION) {
                        startMediaProjectionPump(webSocket);
                        return;
                    }
                    Thread pump = new Thread(
                            () -> runShellPump(webSocket),
                            "astmora-uplink-d" + displayId + "-" + streamId.substring(0, Math.min(6, streamId.length())));
                    pump.setDaemon(true);
                    pump.start();
                }

                @Override
                public void onMessage(WebSocket webSocket, String text) {
                    if (closed.get() || webSocket != ws) return;
                    handleControlText(text);
                }

                @Override
                public void onClosing(WebSocket webSocket, int code, String reason) {
                    if (webSocket != ws) return;
                    close();
                }

                @Override
                public void onClosed(WebSocket webSocket, int code, String reason) {
                    if (webSocket != ws) return;
                    close();
                }

                @Override
                public void onFailure(WebSocket webSocket, Throwable t, Response response) {
                    ScheduledFuture<?> timer = handshakeTimer[0];
                    if (timer != null) timer.cancel(false);
                    if (allowFallbackToPrimary) {
                        if (fallbackTriggered.compareAndSet(false, true) && !opened.get() && !closed.get()) {
                            Log.w(TAG, "direct LAN uplink ws failed before open ("
                                    + (t != null ? t.getMessage() : "unknown")
                                    + "), falling back to bridge tunnel");
                            connectWebSocket(uplinkUrl, false);
                            return;
                        }
                        if (webSocket != ws) {
                            return;
                        }
                    }
                    Log.w(TAG, "uplink ws failed: " + (t != null ? t.getMessage() : "unknown"));
                    close();
                }
            });
            holder[0] = created;
            ws = created;
            if (allowFallbackToPrimary) {
                handshakeTimer[0] = FALLBACK_SCHEDULER.schedule(() -> {
                    if (!opened.get() && !closed.get() && fallbackTriggered.compareAndSet(false, true)) {
                        Log.w(TAG, "direct LAN uplink ws handshake timed out after "
                                + LAN_HANDSHAKE_TIMEOUT_MS + "ms (" + targetUrl
                                + "), falling back to bridge tunnel");
                        try {
                            holder[0].cancel();
                        } catch (Throwable ignored) {
                        }
                        connectWebSocket(uplinkUrl, false);
                    }
                }, LAN_HANDSHAKE_TIMEOUT_MS, TimeUnit.MILLISECONDS);
            }
        }

        private void runShellPump(WebSocket webSocket) {
            try {
                Process.setThreadPriority(Process.THREAD_PRIORITY_DISPLAY);
            } catch (Throwable ignored) {
            }
            Socket sock = null;
            try {
                sock = new Socket();
                sock.setTcpNoDelay(true);
                sock.connect(new InetSocketAddress("127.0.0.1", SHELL_LOOPBACK_PORT), 2000);
                sock.setSoTimeout(0);
                shellSocket = sock;
                OutputStream os = sock.getOutputStream();
                shellOut = os;

                JSONObject startParams = new JSONObject();
                startParams.put("fps", fps);
                startParams.put("bitrateBps", bitrateBps);
                startParams.put("maxEdge", maxEdge);
                startParams.put("displayId", displayId);
                startParams.put("audio", desiredAudioEnabled);
                writeShellLine("STREAM " + startParams.toString());

                DataInputStream dis = new DataInputStream(new BufferedInputStream(sock.getInputStream(), 65536));
                while (!closed.get()) {
                    byte type;
                    try {
                        type = dis.readByte();
                    } catch (EOFException eof) {
                        break;
                    }
                    int len = dis.readInt();
                    if (len <= 0 || len > 8 * 1024 * 1024) {
                        break;
                    }
                    byte[] payload = new byte[len];
                    dis.readFully(payload);

                    if (type == FRAME_TYPE_H264) {
                        boolean isKeyframe = payload.length > 2 && ((payload[1] & 0x01) != 0);
                        long ptsUs = readH264PtsUs(payload);
                        if (!isKeyframe && (waitingForIdr || webSocket.queueSize() > MAX_WS_QUEUE_BYTES || !framePacer.allowDelta(fps))) {
                            waitingForIdr = true;
                            long now = System.currentTimeMillis();
                            if (now - lastBackpressureKeyframeMs >= 450L) {
                                lastBackpressureKeyframeMs = now;
                                writeShellLine("KEYFRAME");
                            }
                            continue;
                        }
                        if (isKeyframe && !framePacer.allowIdr(fps) && webSocket.queueSize() > MAX_WS_IDR_QUEUE_BYTES) {
                            continue;
                        }
                        if (!webSocket.send(ByteString.of(payload))) {
                            break;
                        }
                        framePacer.onFrameSent(ptsUs);
                        if (isKeyframe) {
                            waitingForIdr = false;
                        }
                    } else if (type == FRAME_TYPE_AUDIO) {
                        if (webSocket.queueSize() <= MAX_WS_QUEUE_BYTES) {
                            webSocket.send(ByteString.of(payload));
                        }
                    } else if (type == FRAME_TYPE_META) {
                        String metaJson = new String(payload, StandardCharsets.UTF_8);
                        JSONObject msg = new JSONObject(metaJson);
                        msg.put("type", "meta");
                        webSocket.send(msg.toString());
                    } else if (type == FRAME_TYPE_ERROR) {
                        String errText = new String(payload, StandardCharsets.UTF_8);
                        JSONObject msg = new JSONObject();
                        msg.put("type", "error");
                        msg.put("message", errText);
                        webSocket.send(msg.toString());
                        break;
                    }
                }
            } catch (Throwable t) {
                if (!closed.get()) {
                    Log.w(TAG, "shell pump exited: " + t.getMessage());
                }
            } finally {
                close();
            }
        }

        private void startMediaProjectionPump(WebSocket webSocket) {
            mpInputExecutor = Executors.newSingleThreadExecutor(r -> {
                Thread t = new Thread(() -> {
                    try {
                        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY);
                    } catch (Throwable ignored) {
                    }
                    r.run();
                }, "astmora-mp-in-" + streamId.substring(0, Math.min(6, streamId.length())));
                t.setDaemon(true);
                return t;
            });
            ControlMediaProjectionService.StreamHandle handle = ControlMediaProjectionService.startStream(
                    fps,
                    bitrateBps,
                    maxEdge,
                    new ControlMediaProjectionService.StreamConsumer() {
                        @Override
                        public void onMeta(String metaJson) {
                            if (closed.get()) return;
                            try {
                                webSocket.send(metaJson);
                            } catch (Throwable ignored) {
                            }
                        }

                        @Override
                        public void onH264Packet(byte[] wsPacket, boolean isKeyframe) {
                            if (closed.get()) return;
                            long ptsUs = readH264PtsUs(wsPacket);
                            if (!isKeyframe && (waitingForIdr || webSocket.queueSize() > MAX_WS_QUEUE_BYTES || !framePacer.allowDelta(fps))) {
                                waitingForIdr = true;
                                long now = System.currentTimeMillis();
                                if (now - lastBackpressureKeyframeMs >= 450L) {
                                    lastBackpressureKeyframeMs = now;
                                    ControlMediaProjectionService.StreamHandle h = mpHandle;
                                    if (h != null) h.requestKeyframe();
                                }
                                return;
                            }
                            if (isKeyframe && !framePacer.allowIdr(fps) && webSocket.queueSize() > MAX_WS_IDR_QUEUE_BYTES) {
                                return;
                            }
                            if (!webSocket.send(ByteString.of(wsPacket))) {
                                close();
                                return;
                            }
                            framePacer.onFrameSent(ptsUs);
                            if (isKeyframe) {
                                waitingForIdr = false;
                            }
                        }

                        @Override
                        public void onAudioPacket(byte[] wsPacket) {
                            if (closed.get()) return;
                            if (webSocket.queueSize() <= MAX_WS_QUEUE_BYTES * 2) {
                                webSocket.send(ByteString.of(wsPacket));
                            }
                        }

                        @Override
                        public void onNotice(String message) {
                            if (closed.get() || message == null || message.isEmpty()) return;
                            try {
                                JSONObject msg = new JSONObject();
                                msg.put("type", "notice");
                                msg.put("message", message);
                                webSocket.send(msg.toString());
                            } catch (Throwable ignored) {
                            }
                        }

                        @Override
                        public void onError(String message) {
                            if (closed.get()) return;
                            try {
                                JSONObject msg = new JSONObject();
                                msg.put("type", "error");
                                msg.put("message", message != null ? message : "MediaProjection H.264 异常");
                                webSocket.send(msg.toString());
                            } catch (Throwable ignored) {
                            }
                            close();
                        }

                        @Override
                        public void onClosed(String reason) {
                            close();
                        }
                    });
            if (handle == null) {
                try {
                    JSONObject msg = new JSONObject();
                    msg.put("type", "error");
                    msg.put("message", "media_projection_unavailable");
                    webSocket.send(msg.toString());
                } catch (Throwable ignored) {
                }
                close();
                return;
            }
            if (closed.get()) {
                handle.stop();
                return;
            }
            mpHandle = handle;
            if (desiredAudioEnabled) {
                handle.setAudioEnabled(true);
            }
        }

        private void handleMediaProjectionInput(JSONObject payload) {
            if (payload == null || closed.get()) return;
            String op = payload.optString("operation", payload.optString("action", ""))
                    .trim()
                    .toLowerCase(Locale.ROOT);
            if (op.isEmpty()) return;

            JSONObject execPayload = null;
            boolean isRawTouch = "touch_down".equals(op) || "down".equals(op)
                    || "touch_move".equals(op) || "move".equals(op)
                    || "touch_up".equals(op) || "up".equals(op)
                    || "touch_cancel".equals(op) || "cancel".equals(op);
            if (isRawTouch) {
                int x = payload.optInt("x", -1);
                int y = payload.optInt("y", -1);
                if (ControlAccessibilityEngine.dispatchRealtimeTouch(op, x, y)) {
                    return;
                }
            }
            if ("touch_down".equals(op) || "down".equals(op)) {
                int x = payload.optInt("x", -1);
                int y = payload.optInt("y", -1);
                if (x >= 0 && y >= 0) {
                    touchActive = true;
                    touchDownX = x;
                    touchDownY = y;
                    touchLastX = x;
                    touchLastY = y;
                    touchDownAtMs = System.currentTimeMillis();
                }
                return;
            } else if ("touch_move".equals(op) || "move".equals(op)) {
                int x = payload.optInt("x", -1);
                int y = payload.optInt("y", -1);
                if (touchActive && x >= 0 && y >= 0) {
                    touchLastX = x;
                    touchLastY = y;
                }
                return;
            } else if ("touch_cancel".equals(op) || "cancel".equals(op)) {
                touchActive = false;
                return;
            } else if ("touch_up".equals(op) || "up".equals(op)) {
                int endX = payload.optInt("x", touchLastX);
                int endY = payload.optInt("y", touchLastY);
                if (!touchActive) {
                    if (endX >= 0 && endY >= 0) {
                        execPayload = new JSONObject();
                        try {
                            execPayload.put("operation", "tap");
                            execPayload.put("x", endX);
                            execPayload.put("y", endY);
                        } catch (Throwable ignored) {
                        }
                    }
                } else {
                    touchActive = false;
                    long heldMs = Math.max(40L, System.currentTimeMillis() - touchDownAtMs);
                    double dist = Math.hypot(endX - touchDownX, endY - touchDownY);
                    execPayload = new JSONObject();
                    try {
                        if (dist > 18.0) {
                            execPayload.put("operation", "swipe");
                            execPayload.put("x1", touchDownX);
                            execPayload.put("y1", touchDownY);
                            execPayload.put("x2", endX);
                            execPayload.put("y2", endY);
                            execPayload.put("durationMs", (int) Math.max(70L, Math.min(heldMs, 240L)));
                        } else if (heldMs >= 450L) {
                            execPayload.put("operation", "long_press");
                            execPayload.put("x", endX);
                            execPayload.put("y", endY);
                            execPayload.put("durationMs", (int) Math.min(heldMs, 1200L));
                        } else {
                            execPayload.put("operation", "tap");
                            execPayload.put("x", endX);
                            execPayload.put("y", endY);
                        }
                    } catch (Throwable ignored) {
                    }
                }
            } else if ("wheel".equals(op)) {
                long now = System.currentTimeMillis();
                if (now - lastWheelGestureMs < 90L) {
                    return;
                }
                lastWheelGestureMs = now;
                int dy = payload.optInt("dy", -1);
                execPayload = new JSONObject();
                try {
                    execPayload.put("operation", "scroll");
                    execPayload.put("direction", dy < 0 ? "down" : "up");
                } catch (Throwable ignored) {
                }
            } else if ("pinch".equals(op)) {
                return;
            } else {
                execPayload = payload;
            }

            if (execPayload == null) return;
            try {
                JSONObject res = ControlAccessibilityEngine.performDirectHumanInputSync(execPayload);
                if (res != null && !res.optBoolean("ok", true)) {
                    String errMsg = res.optString("error", "");
                    long now = System.currentTimeMillis();
                    if (!errMsg.isEmpty() && now - lastA11yInputWarnMs >= 4000L) {
                        lastA11yInputWarnMs = now;
                        WebSocket w = ws;
                        if (w != null && !closed.get()) {
                            JSONObject notice = new JSONObject();
                            notice.put("type", "input_error");
                            notice.put("message", errMsg);
                            w.send(notice.toString());
                        }
                    }
                }
            } catch (Throwable t) {
                Log.w(TAG, "MediaProjection accessibility input failed: " + t.getMessage());
            }
        }

        private void handleControlText(String text) {
            try {
                JSONObject obj = new JSONObject(text);
                String type = obj.optString("type", "").trim();
                if ("ack".equals(type) || "frame_ack".equals(type)) {
                    long ptsUs = obj.optLong("pts_us", obj.optLong("pts", 0L));
                    if (ptsUs > 0L) {
                        framePacer.onAck(ptsUs);
                    }
                    return;
                }
                if ("ping".equals(type)) {
                    WebSocket w = ws;
                    if (w != null && !closed.get()) {
                        JSONObject pong = new JSONObject();
                        pong.put("type", "pong");
                        if (obj.has("t")) {
                            pong.put("t", obj.get("t"));
                        }
                        w.send(pong.toString());
                    }
                    return;
                }
                if (mode == Mode.MEDIA_PROJECTION) {
                    ControlMediaProjectionService.StreamHandle h = mpHandle;
                    if ("keyframe".equals(type)) {
                        if (h != null) h.requestKeyframe();
                    } else if ("config".equals(type)) {
                        int bps = obj.optInt("bitrate_bps", 0);
                        if (bps <= 0) {
                            int kbps = obj.optInt("bitrate_kbps", 0);
                            if (kbps > 0) bps = kbps * 1000;
                        }
                        int nextFps = obj.optInt("fps", 0);
                        int nextMaxEdge = obj.optInt("max_edge", obj.optInt("maxEdge", 0));
                        if (h != null && (bps > 0 || nextFps > 0 || nextMaxEdge > 0)) {
                            h.updateConfig(
                                    nextFps > 0 ? nextFps : null,
                                    nextMaxEdge > 0 ? nextMaxEdge : null,
                                    bps > 0 ? bps : null);
                        }
                    } else if ("input".equals(type)) {
                        JSONObject payload = obj.optJSONObject("payload");
                        ExecutorService exec = mpInputExecutor;
                        if (payload != null && exec != null && !exec.isShutdown()) {
                            exec.execute(() -> handleMediaProjectionInput(payload));
                        }
                    } else if ("audio".equals(type)) {
                        boolean enabled = obj.optBoolean("enabled", false);
                        desiredAudioEnabled = enabled;
                        if (h != null) h.setAudioEnabled(enabled);
                    } else if ("stop".equals(type)) {
                        close();
                    }
                    return;
                }
                if ("keyframe".equals(type)) {
                    writeShellLine("KEYFRAME");
                } else if ("config".equals(type)) {
                    int bps = obj.optInt("bitrate_bps", 0);
                    if (bps <= 0) {
                        int kbps = obj.optInt("bitrate_kbps", 0);
                        if (kbps > 0) bps = kbps * 1000;
                    }
                    if (bps > 0) {
                        writeShellLine("BITRATE " + bps);
                    }
                } else if ("input".equals(type)) {
                    JSONObject payload = obj.optJSONObject("payload");
                    if (payload != null) {
                        writeShellLine("INPUT " + payload.toString().replace('\n', ' ').replace('\r', ' '));
                    }
                } else if ("audio".equals(type)) {
                    boolean enabled = obj.optBoolean("enabled", false);
                    desiredAudioEnabled = enabled;
                    writeShellLine(enabled ? "AUDIO ON" : "AUDIO OFF");
                } else if ("stop".equals(type)) {
                    close();
                }
            } catch (Throwable ignored) {
            }
        }

        private void writeShellLine(String line) {
            OutputStream os = shellOut;
            if (os == null || closed.get()) return;
            synchronized (shellWriteLock) {
                try {
                    os.write((line + "\n").getBytes(StandardCharsets.UTF_8));
                    os.flush();
                } catch (Throwable ignored) {
                }
            }
        }

        void close() {
            if (!closed.compareAndSet(false, true)) return;
            SESSIONS.remove(streamId, this);
            if (wifiLockAcquired.compareAndSet(true, false)) {
                releaseLowLatencyWifiLock();
            }
            if (mode == Mode.MEDIA_PROJECTION) {
                ControlAccessibilityEngine.cancelRealtimeTouch();
            }
            ControlMediaProjectionService.StreamHandle h = mpHandle;
            mpHandle = null;
            if (h != null) {
                try {
                    h.stop();
                } catch (Throwable ignored) {
                }
            }
            ExecutorService exec = mpInputExecutor;
            mpInputExecutor = null;
            if (exec != null) {
                try {
                    exec.shutdownNow();
                } catch (Throwable ignored) {
                }
            }
            OutputStream os = shellOut;
            shellOut = null;
            if (os != null) {
                synchronized (shellWriteLock) {
                    try {
                        os.write("STOP\n".getBytes(StandardCharsets.UTF_8));
                        os.flush();
                    } catch (Throwable ignored) {
                    }
                }
            }
            Socket s = shellSocket;
            shellSocket = null;
            if (s != null) {
                try {
                    s.close();
                } catch (Throwable ignored) {
                }
            }
            WebSocket w = ws;
            ws = null;
            if (w != null) {
                try {
                    w.close(1000, "stream-closed");
                } catch (Throwable ignored) {
                }
            }
        }
    }
}
