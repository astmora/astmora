package ai.astmora.control;

import android.content.Context;
import android.net.Uri;
import android.os.Process;
import android.util.Log;
import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ConcurrentHashMap;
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
    private static final long MAX_WS_QUEUE_BYTES = 512L * 1024L;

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

    public static JSONObject start(
            Context context,
            String activeBridgeWsUrl,
            String authToken,
            String streamId,
            int fps,
            int bitrateBps,
            int maxEdge,
            int displayId) throws Exception {
        if (streamId == null || streamId.trim().isEmpty()) {
            return err("缺少 streamId");
        }
        if (!AndroidControlExecutor.isShellAlive()) {
            ControlShellBootstrapper.ensureStartedBlocking(context, false, 1800L);
        }
        if (!AndroidControlExecutor.isShellAlive()) {
            return err("shell_host_unavailable");
        }
        String cleanStreamId = streamId.trim();
        int safeDisplayId = Math.max(0, displayId);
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
                cleanStreamId,
                uplinkUrl,
                authToken != null ? authToken.trim() : "",
                Math.max(15, Math.min(120, fps)),
                Math.max(1_000_000, Math.min(32_000_000, bitrateBps)),
                Math.max(720, Math.min(2400, maxEdge)),
                safeDisplayId);
        SESSIONS.put(cleanStreamId, sess);
        sess.open();

        JSONObject out = new JSONObject();
        out.put("ok", true);
        out.put("streamId", cleanStreamId);
        out.put("displayId", safeDisplayId);
        out.put("virtualH264", true);
        out.put("codec", "h264");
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
        final String streamId;
        final int displayId;
        private final String uplinkUrl;
        private final String authToken;
        private final int fps;
        private final int bitrateBps;
        private final int maxEdge;

        private final AtomicBoolean closed = new AtomicBoolean(false);
        private final Object shellWriteLock = new Object();
        private volatile WebSocket ws;
        private volatile Socket shellSocket;
        private volatile OutputStream shellOut;
        private volatile long lastBackpressureKeyframeMs = 0L;
        private volatile boolean waitingForIdr = false;

        Session(
                String streamId,
                String uplinkUrl,
                String authToken,
                int fps,
                int bitrateBps,
                int maxEdge,
                int displayId) {
            this.streamId = streamId;
            this.uplinkUrl = uplinkUrl;
            this.authToken = authToken;
            this.fps = fps;
            this.bitrateBps = bitrateBps;
            this.maxEdge = maxEdge;
            this.displayId = displayId;
        }

        void open() {
            Request.Builder rb = new Request.Builder().url(uplinkUrl);
            if (!authToken.isEmpty()) {
                rb.header("Authorization", "Bearer " + authToken);
            }
            ws = SHARED_CLIENT.newWebSocket(rb.build(), new WebSocketListener() {
                @Override
                public void onOpen(WebSocket webSocket, Response response) {
                    if (closed.get()) {
                        webSocket.close(1000, "already-closed");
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
                    if (closed.get()) return;
                    handleControlText(text);
                }

                @Override
                public void onClosing(WebSocket webSocket, int code, String reason) {
                    close();
                }

                @Override
                public void onClosed(WebSocket webSocket, int code, String reason) {
                    close();
                }

                @Override
                public void onFailure(WebSocket webSocket, Throwable t, Response response) {
                    Log.w(TAG, "uplink ws failed: " + (t != null ? t.getMessage() : "unknown"));
                    close();
                }
            });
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
                        if (!isKeyframe && (waitingForIdr || webSocket.queueSize() > MAX_WS_QUEUE_BYTES)) {
                            waitingForIdr = true;
                            long now = System.currentTimeMillis();
                            if (now - lastBackpressureKeyframeMs >= 450L) {
                                lastBackpressureKeyframeMs = now;
                                writeShellLine("KEYFRAME");
                            }
                            continue;
                        }
                        if (!webSocket.send(ByteString.of(payload))) {
                            break;
                        }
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

        private void handleControlText(String text) {
            try {
                JSONObject obj = new JSONObject(text);
                String type = obj.optString("type", "").trim();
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
