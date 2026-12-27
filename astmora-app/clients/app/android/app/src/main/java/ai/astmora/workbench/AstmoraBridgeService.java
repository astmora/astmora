package ai.astmora.workbench;

import ai.astmora.control.AndroidControlExecutor;
import ai.astmora.control.ControlShellBootstrapper;
import ai.astmora.control.MobileStreamUplink;
import android.app.KeyguardManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.RemoteInput;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.os.SystemClock;
import android.os.PowerManager;
import android.util.Log;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.regex.Pattern;


import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;
import okhttp3.WebSocket;
import okhttp3.WebSocketListener;

public class AstmoraBridgeService extends Service {
    private static final String TAG = "AstmoraBridge";
    private static final String LEGACY_CHANNEL_ID = "astmora_device_bridge";
    private static final String CHANNEL_ID = "astmora_device_bridge_v2";
    private static final String AGENT_CHANNEL_ID = "astmora_agent_banner_v1";
    private static final String DECISION_CHANNEL_ID = "astmora_decision_v1";
    private static final String GROUP_CHANNEL_ID = "astmora_group_messages_v1";
    private static final String ACTION_INLINE_REPLY =
        "ai.astmora.action.INLINE_REPLY";
    private static final String ACTION_RESOLVE_APPROVAL =
        "ai.astmora.action.RESOLVE_APPROVAL";
    private static final String REPLY_KEY = "notification_inline_reply";
    private static final String EXTRA_REPLY_AGENT = "reply_agent";
    private static final String EXTRA_REPLY_SESSION = "reply_session";
    private static final String EXTRA_APPROVAL_ID = "approval_id";
    private static final String EXTRA_APPROVAL_DECISION = "approval_decision";
    private static final String EXTRA_DECISION_KIND = "decision_kind";
    private static final String EXTRA_DECISION_ID = "decision_id";
    private static final String EXTRA_GROUP_ID = "group_id";
    private static final MediaType JSON_MEDIA =
        MediaType.parse("application/json; charset=utf-8");
    private static final int NOTIFICATION_ID = 4301;
    private static final String PREFS = "astmora_device_bridge";
    private static final String NOTIFICATION_PREFS = "astmora_agent_notifications";
    private static final String NOTIFICATION_CURSOR = "personal_assistant_main_cursor";
    private static final String PROACTIVE_AGENT_ID = "personal-assistant";
    private static final String PROACTIVE_MAIN_SESSION = "main";
    private static final String CONVERSATION_SHORTCUT_PREFIX = "astmora-conv-v2-";
    private static final String LEGACY_SHORTCUT_PREFIX = "astmora-agent-";
    private static final int BRAND_ACCENT_COLOR = 0xFF1F7A54;
    private static final int MAX_NOTIFICATION_CHARS = 320;
    private static final long NOTIFICATION_DEDUP_WINDOW_MS = 90_000L;
    private static final Pattern MD_CODE_FENCE = Pattern.compile("(?m)^\\s*```[a-zA-Z0-9_-]*\\s*$");
    private static final Pattern MD_LINK = Pattern.compile("\\[([^\\]]+)]\\(([^)\\s]+)\\)");
    private static final Pattern MD_HEADING = Pattern.compile("(?m)^\\s*#{1,6}\\s+");
    private static final Pattern MD_BLOCKQUOTE = Pattern.compile("(?m)^\\s*>\\s?");
    private static final Pattern MD_LIST_BULLET = Pattern.compile("(?m)^\\s*[-*+]\\s+");
    private static final Pattern MD_BOLD_ASTERISK = Pattern.compile("\\*\\*(.+?)\\*\\*", Pattern.DOTALL);
    private static final Pattern MD_BOLD_UNDERSCORE = Pattern.compile("(?<![\\w\\u4e00-\\u9fff])__(.+?)__(?![\\w\\u4e00-\\u9fff])", Pattern.DOTALL);
    private static final Pattern MD_STRIKE = Pattern.compile("~~(.+?)~~", Pattern.DOTALL);
    private static final Pattern MD_INLINE_CODE = Pattern.compile("`([^`\\n]+)`");
    private static final Pattern MD_RECORD_ID_PAREN = Pattern.compile("\\s*[（(]\\s*record_id\\s*[:：]?\\s*[^)）]+[)）]");
    private static final Pattern MD_EXCESS_NEWLINES = Pattern.compile("\\n{3,}");
    private static final Object replyLock = new Object();
    private static final Object notificationDedupLock = new Object();
    private static final Map<String, Long> recentNotificationTimestamps = new HashMap<>();
    private static final Set<Integer> postedAgentNotificationIds = new HashSet<>();
    private static final Map<String, Integer> decisionNotificationIds = new HashMap<>();
    private static volatile boolean staleShortcutsCleaned;
    private static volatile boolean appInForeground;
    private static volatile boolean lastReportedFocused;
    private static final Map<String, String[]> pendingReplyTargets = new HashMap<>();
    private static final Set<String> activeReplySessions = new HashSet<>();
    private static volatile AstmoraBridgeService activeInstance;

    private OkHttpClient client;
    private volatile WebSocket socket;
    private volatile WebSocket connectingSocket;
    private volatile long connectingSince;
    private PowerManager.WakeLock wakeLock;
    private WifiManager.WifiLock wifiLock;
    private final Object powerLockGuard = new Object();
    private int activeCommandLockRefs;
    private boolean screenInteractive = true;
    private android.content.BroadcastReceiver screenStateReceiver;
    private ExecutorService executor;
    private ExecutorService controlExecutor;
    private AndroidControlExecutor controlEngine;
    private ScheduledExecutorService watchdog;
    private String serverUrl;
    private String connectingUrl;
    private final java.util.List<String> serverUrls = new java.util.ArrayList<>();
    private int candidateIndex;
    private int failedCandidatesInRound;
    private String clientId;
    private String deviceName;
    private int retry;
    private volatile long lastPongAt;
    private volatile boolean reconnectPending;

    public static boolean isConnected() {
        AstmoraBridgeService current = activeInstance;
        return current != null && current.socket != null;
    }

    public static boolean isReconnecting() {
        AstmoraBridgeService current = activeInstance;
        return current != null && current.socket == null &&
            (current.connectingSocket != null || current.reconnectPending);
    }

    public static void setAppInForeground(Context context, boolean inForeground) {
        appInForeground = inForeground;
        if (inForeground && context != null) {
            cancelPostedAgentNotifications(context);
            cancelPostedDecisionNotifications(context);
        }
        AstmoraBridgeService current = activeInstance;
        if (current != null && context != null) {
            current.sendPresenceUpdate(isUserViewingApp(context));
        }
    }

    static boolean isUserViewingApp(Context context) {
        if (!appInForeground) return false;
        if (context == null) return true;
        PowerManager power = context.getSystemService(PowerManager.class);
        if (power != null && !power.isInteractive()) return false;
        KeyguardManager keyguard = context.getSystemService(KeyguardManager.class);
        if (keyguard != null && keyguard.isKeyguardLocked()) return false;
        return true;
    }

    private static void cancelPostedAgentNotifications(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;
        List<Integer> ids;
        synchronized (notificationDedupLock) {
            if (postedAgentNotificationIds.isEmpty()) return;
            ids = new ArrayList<>(postedAgentNotificationIds);
            postedAgentNotificationIds.clear();
        }
        for (Integer id : ids) {
            if (id != null && id != NOTIFICATION_ID) {
                manager.cancel(id);
            }
        }
    }

    private static void cancelPostedDecisionNotifications(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;
        List<Integer> ids;
        synchronized (notificationDedupLock) {
            if (decisionNotificationIds.isEmpty()) return;
            ids = new ArrayList<>(decisionNotificationIds.values());
            decisionNotificationIds.clear();
        }
        for (Integer id : ids) {
            if (id != null && id != NOTIFICATION_ID) {
                manager.cancel(id);
            }
        }
    }

    private static void cancelDecisionNotification(Context context, String decisionKey) {
        if (context == null || decisionKey == null || decisionKey.isEmpty()) return;
        Integer notifId;
        synchronized (notificationDedupLock) {
            notifId = decisionNotificationIds.remove(decisionKey);
        }
        if (notifId != null && notifId != NOTIFICATION_ID) {
            NotificationManager manager = context.getSystemService(NotificationManager.class);
            if (manager != null) {
                manager.cancel(notifId);
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        activeInstance = this;
        ServerEndpointStore.init(this);
        // Application-level watchdog already sends {"type":"ping"} every 20s and verifies
        // lastPongAt > 45_000L; omit duplicate OkHttp protocol-level pingInterval to cut radio wakeups.
        client = new OkHttpClient.Builder()
            .connectTimeout(10, TimeUnit.SECONDS)
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .build();
        executor = Executors.newFixedThreadPool(4);
        controlExecutor = Executors.newFixedThreadPool(3);
        controlEngine = new AndroidControlExecutor(this);
        ControlShellBootstrapper.tryAutoStartAsync(this, "bridge_create");
        watchdog = Executors.newSingleThreadScheduledExecutor();
        watchdog.scheduleWithFixedDelay(
            this::sendApplicationPing,
            1,
            20,
            TimeUnit.SECONDS
        );
        startNotification();
        createAgentNotificationChannel(this);
        createDecisionNotificationChannel(this);
        // Balance zero-stall screen-on networking with full screen-off deep sleep:
        // - PARTIAL_WAKE_LOCK is acquired only briefly (<=30s) during active device commands so
        //   the device enters APSS deep sleep overnight.
        // - WifiLock (low-latency / disables 802.11 PSM) is held while the screen is ON (or a
        //   device command is executing) to prevent high TX-retry micro-stalls & frame drops, and
        //   released immediately on ACTION_SCREEN_OFF.
        PowerManager power = (PowerManager) getSystemService(Context.POWER_SERVICE);
        if (power != null) {
            wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "astmora:device-bridge");
            wakeLock.setReferenceCounted(false);
            screenInteractive = power.isInteractive();
        }
        WifiManager wifi = getApplicationContext().getSystemService(WifiManager.class);
        if (wifi != null) {
            wifiLock = wifi.createWifiLock(
                WifiManager.WIFI_MODE_FULL_HIGH_PERF,
                "astmora:device-bridge-network"
            );
            wifiLock.setReferenceCounted(false);
        }
        synchronized (powerLockGuard) {
            syncWifiLockLocked();
        }
        registerScreenStateReceiver();
    }

    private void registerScreenStateReceiver() {
        if (screenStateReceiver != null) return;
        screenStateReceiver = new android.content.BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                if (intent == null) return;
                String action = intent.getAction();
                if (Intent.ACTION_SCREEN_ON.equals(action)) {
                    synchronized (powerLockGuard) {
                        screenInteractive = true;
                        syncWifiLockLocked();
                    }
                } else if (Intent.ACTION_SCREEN_OFF.equals(action)) {
                    synchronized (powerLockGuard) {
                        screenInteractive = false;
                        syncWifiLockLocked();
                    }
                }
            }
        };
        android.content.IntentFilter filter = new android.content.IntentFilter();
        filter.addAction(Intent.ACTION_SCREEN_ON);
        filter.addAction(Intent.ACTION_SCREEN_OFF);
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                registerReceiver(screenStateReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
            } else {
                registerReceiver(screenStateReceiver, filter);
            }
        } catch (Throwable ignored) {
        }
    }

    private void syncWifiLockLocked() {
        if (wifiLock == null) return;
        boolean shouldHold = screenInteractive || activeCommandLockRefs > 0;
        if (shouldHold && !wifiLock.isHeld()) {
            try {
                wifiLock.acquire();
            } catch (Throwable ignored) {
            }
        } else if (!shouldHold && wifiLock.isHeld()) {
            try {
                wifiLock.release();
            } catch (Throwable ignored) {
            }
        }
    }

    private void acquireActiveCommandLocks() {
        synchronized (powerLockGuard) {
            activeCommandLockRefs += 1;
            if (wakeLock != null) {
                try {
                    wakeLock.acquire(30_000L);
                } catch (Throwable ignored) {
                }
            }
            syncWifiLockLocked();
        }
    }

    private void releaseActiveCommandLocks() {
        synchronized (powerLockGuard) {
            if (activeCommandLockRefs > 0) {
                activeCommandLockRefs -= 1;
            }
            if (activeCommandLockRefs == 0) {
                if (wakeLock != null && wakeLock.isHeld()) {
                    try {
                        wakeLock.release();
                    } catch (Throwable ignored) {
                    }
                }
            }
            syncWifiLockLocked();
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        ServerEndpointStore.init(this);
        if (intent != null && ACTION_INLINE_REPLY.equals(intent.getAction())) {
            handleInlineReply(intent);
        }
        boolean hasConfiguration = intent != null
            && intent.hasExtra("url")
            && intent.hasExtra("client_id");
        if (hasConfiguration) {
            String nextUrl = intent.getStringExtra("url");
            String nextUrlsExtra = intent.getStringExtra("urls");
            String nextClientId = intent.getStringExtra("client_id");
            String nextName = intent.getStringExtra("name");
            if (nextUrl == null || nextUrl.trim().isEmpty()
                || nextClientId == null || nextClientId.trim().isEmpty()) {
                stopSelf();
                return START_NOT_STICKY;
            }
            nextUrl = nextUrl.trim();
            nextClientId = nextClientId.trim();
            boolean urlsChanged = syncServerUrls(nextUrl, nextUrlsExtra);
            String targetUrl = serverUrls.isEmpty() ? nextUrl : serverUrls.get(0);
            boolean urlChanged = !targetUrl.equals(serverUrl);
            boolean clientChanged = !nextClientId.equals(clientId);
            boolean nameChanged = nextName != null
                && (deviceName == null || !nextName.equals(deviceName));
            synchronized (this) {
                serverUrl = targetUrl;
                candidateIndex = 0;
                failedCandidatesInRound = 0;
            }
            clientId = nextClientId;
            android.content.SharedPreferences.Editor saved =
                getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                    .putString("url", serverUrl)
                    .putString("urls", joinUrls(serverUrls))
                    .putString("client_id", clientId);
            if (nextName != null) {
                deviceName = nextName;
                saved.putString("name", deviceName);
            }
            saved.apply();
            if ((urlChanged || urlsChanged || clientChanged || nameChanged)
                && (socket != null || connectingSocket != null)) {
                resetConnection();
            }
        } else {
            android.content.SharedPreferences saved =
                getSharedPreferences(PREFS, Context.MODE_PRIVATE);
            String savedUrl = saved.getString("url", serverUrl);
            String savedUrls = saved.getString("urls", null);
            syncServerUrls(savedUrl, savedUrls);
            if (serverUrl == null && !serverUrls.isEmpty()) {
                serverUrl = serverUrls.get(0);
            }
            clientId = saved.getString("client_id", clientId);
            deviceName = saved.getString("name", deviceName);
        }
        if (serverUrl == null || clientId == null) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (intent != null && ACTION_RESOLVE_APPROVAL.equals(intent.getAction())) {
            handleQuickApprovalAction(intent);
        }
        connect();
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        if (activeInstance == this) activeInstance = null;
        MobileStreamUplink.stopAll();
        if (watchdog != null) watchdog.shutdownNow();
        if (socket != null) socket.close(1000, "service-stopped");
        socket = null;
        if (executor != null) executor.shutdown();
        if (controlExecutor != null) controlExecutor.shutdownNow();
        if (screenStateReceiver != null) {
            try {
                unregisterReceiver(screenStateReceiver);
            } catch (Throwable ignored) {
            }
            screenStateReceiver = null;
        }
        synchronized (powerLockGuard) {
            if (wakeLock != null && wakeLock.isHeld()) wakeLock.release();
            if (wifiLock != null && wifiLock.isHeld()) wifiLock.release();
        }
        super.onDestroy();
    }

    private synchronized boolean syncServerUrls(String primaryFallback, String joinedFallback) {
        java.util.List<String> next = new java.util.ArrayList<>(
            ServerEndpointStore.candidateWebSocketUrls(this)
        );
        if (next.isEmpty() && joinedFallback != null && !joinedFallback.trim().isEmpty()) {
            for (String item : joinedFallback.split("\n")) {
                String trimmed = item.trim();
                if (!trimmed.isEmpty() && !next.contains(trimmed)) {
                    next.add(trimmed);
                }
            }
        }
        if (next.isEmpty() && primaryFallback != null && !primaryFallback.trim().isEmpty()) {
            next.add(primaryFallback.trim());
        }
        boolean changed = !next.equals(serverUrls);
        if (changed) {
            serverUrls.clear();
            serverUrls.addAll(next);
            if (candidateIndex >= serverUrls.size()) {
                candidateIndex = 0;
            }
            if (!serverUrls.isEmpty() && (serverUrl == null || !serverUrls.contains(serverUrl))) {
                serverUrl = serverUrls.get(0);
            }
        }
        return changed;
    }

    private static String joinUrls(java.util.List<String> urls) {
        StringBuilder sb = new StringBuilder();
        for (int index = 0; index < urls.size(); index += 1) {
            if (index > 0) sb.append('\n');
            sb.append(urls.get(index));
        }
        return sb.toString();
    }

    private synchronized void connect() {
        if (socket != null) return;
        if (connectingSocket != null) return;
        if (failedCandidatesInRound == 0) {
            syncServerUrls(serverUrl, null);
        }
        if (!serverUrls.isEmpty()) {
            int safeIndex = Math.floorMod(candidateIndex, serverUrls.size());
            candidateIndex = safeIndex;
            serverUrl = serverUrls.get(safeIndex);
        }
        if (serverUrl == null || serverUrl.trim().isEmpty()) return;
        connectingSince = SystemClock.elapsedRealtime();
        connectingUrl = serverUrl;
        OkHttpClient attemptClient = serverUrls.size() > 1
            ? client.newBuilder().connectTimeout(4, TimeUnit.SECONDS).build()
            : client;
        connectingSocket = attemptClient.newWebSocket(
            new Request.Builder().url(serverUrl).build(),
            listener
        );
    }

    private synchronized void resetConnection() {
        retry = 0;
        candidateIndex = 0;
        failedCandidatesInRound = 0;
        WebSocket current = socket;
        WebSocket connecting = connectingSocket;
        socket = null;
        connectingSocket = null;
        connectingUrl = null;
        if (current != null) current.close(1000, "configuration-changed");
        if (connecting != null) connecting.cancel();
        connect();
    }

    private synchronized void recordSocketFailure(String failedUrl) {
        if (failedUrl != null && !failedUrl.trim().isEmpty()) {
            ServerEndpointStore.markWebSocketFailed(this, failedUrl);
        }
        failedCandidatesInRound += 1;
        if (serverUrls.size() > 1) {
            candidateIndex = (candidateIndex + 1) % serverUrls.size();
            serverUrl = serverUrls.get(candidateIndex);
        }
    }

    private final WebSocketListener listener = new WebSocketListener() {
        @Override
        public void onOpen(WebSocket webSocket, Response response) {
            String activeUrl;
            synchronized (AstmoraBridgeService.this) {
                if (connectingSocket != webSocket) {
                    webSocket.close(1000, "superseded");
                    return;
                }
                activeUrl = connectingUrl != null ? connectingUrl : serverUrl;
            }
            try {
                boolean viewing = isUserViewingApp(AstmoraBridgeService.this);
                lastReportedFocused = viewing;
                JSONObject hello = new JSONObject();
                hello.put("type", "hello");
                hello.put("clientId", clientId);
                hello.put("clientType", "mobile");
                hello.put("kind", "android");
                hello.put("interactive", true);
                hello.put("control", true);
                hello.put("focused", viewing);
                hello.put("visible", viewing);
                hello.put("protocolVersion", 1);
                hello.put("name", deviceName == null ? "Android" : deviceName);
                hello.put("deviceAddress", deviceAddress());
                if (webSocket.send(hello.toString())) {
                    synchronized (AstmoraBridgeService.this) {
                        socket = webSocket;
                        connectingSocket = null;
                        if (activeUrl != null) serverUrl = activeUrl;
                        retry = 0;
                        lastPongAt = SystemClock.elapsedRealtime();
                    }
                    ControlShellBootstrapper.tryAutoStartAsync(AstmoraBridgeService.this, "ws_open");
                    return;
                }
                webSocket.cancel();
            } catch (Exception error) {
                Log.e(TAG, "hello failed", error);
                webSocket.cancel();
            }
            synchronized (AstmoraBridgeService.this) {
                if (connectingSocket == webSocket) connectingSocket = null;
                if (socket == webSocket) socket = null;
                recordSocketFailure(activeUrl);
            }
            scheduleReconnect();
        }

        @Override
        public void onMessage(WebSocket webSocket, String text) {
            try {
                JSONObject raw = new JSONObject(text);
                if ("pong".equals(raw.optString("type"))) {
                    lastPongAt = SystemClock.elapsedRealtime();
                    return;
                }
                if ("hello.ok".equals(raw.optString("type"))) {
                    String activeUrl;
                    synchronized (AstmoraBridgeService.this) {
                        retry = 0;
                        failedCandidatesInRound = 0;
                        activeUrl = serverUrl;
                    }
                    if (activeUrl != null) {
                        ServerEndpointStore.markWebSocketSuccess(AstmoraBridgeService.this, activeUrl);
                    }
                    executor.execute(AstmoraBridgeService.this::catchUpPersonalAssistant);
                    return;
                }
                handleSessionMessage(raw);
            } catch (Exception error) {
                Log.e(TAG, "bridge message parse failed", error);
            }
        }

        @Override
        public void onFailure(WebSocket webSocket, Throwable error, Response response) {
            Log.w(TAG, "bridge socket failed", error);
            String failedUrl = null;
            boolean relevant = false;
            synchronized (AstmoraBridgeService.this) {
                if (socket == webSocket) {
                    socket = null;
                    failedUrl = serverUrl;
                    relevant = true;
                } else if (connectingSocket == webSocket) {
                    connectingSocket = null;
                    failedUrl = connectingUrl != null ? connectingUrl : serverUrl;
                    connectingUrl = null;
                    relevant = true;
                }
                if (relevant) {
                    recordSocketFailure(failedUrl);
                }
            }
            if (!relevant) return;
            if (failedUrl != null
                    && (failedUrl.contains("://127.0.0.1:") || failedUrl.contains("://localhost:"))) {
                ai.astmora.workbench.BridgeMeshTunnelHealer.healAsync(
                        AstmoraBridgeService.this,
                        () -> {
                            synchronized (AstmoraBridgeService.this) {
                                syncServerUrls(null, null);
                            }
                            resetConnection();
                        }
                );
            }
            handleDisconnected();
            scheduleReconnect();
        }

        @Override
        public void onClosed(WebSocket webSocket, int code, String reason) {
            Log.w(TAG, "bridge socket closed: " + code + " " + reason);
            boolean relevant = false;
            synchronized (AstmoraBridgeService.this) {
                if (socket == webSocket) {
                    socket = null;
                    relevant = true;
                } else if (connectingSocket == webSocket) {
                    connectingSocket = null;
                    connectingUrl = null;
                    relevant = true;
                }
            }
            if (!relevant) return;
            handleDisconnected();
            scheduleReconnect();
        }
    };

    private void sendPresenceUpdate(boolean focused) {
        lastReportedFocused = focused;
        WebSocket current = socket;
        if (current == null) return;
        try {
            JSONObject frame = new JSONObject();
            frame.put("type", "presence");
            frame.put("focused", focused);
            frame.put("visible", focused);
            frame.put("interactive", true);
            current.send(frame.toString());
        } catch (Exception error) {
            Log.w(TAG, "presence update send failed", error);
        }
    }

    private synchronized void sendApplicationPing() {
        WebSocket current = socket;
        if (current == null) {
            WebSocket connecting = connectingSocket;
            if (connecting != null) {
                if (SystemClock.elapsedRealtime() - connectingSince < 20_000L) return;
                String timedOutUrl = connectingUrl != null ? connectingUrl : serverUrl;
                connectingSocket = null;
                connectingUrl = null;
                connecting.cancel();
                recordSocketFailure(timedOutUrl);
            }
            scheduleReconnect();
            return;
        }
        boolean viewing = isUserViewingApp(this);
        if (viewing != lastReportedFocused) {
            sendPresenceUpdate(viewing);
        }
        boolean queued = false;
        try {
            queued = current.send(new JSONObject().put("type", "ping").toString());
        } catch (Exception error) {
            Log.w(TAG, "bridge ping encode failed", error);
        }
        if (queued) {
            if (SystemClock.elapsedRealtime() - lastPongAt > 45_000L) {
                if (socket == current) socket = null;
                current.cancel();
                recordSocketFailure(serverUrl);
                scheduleReconnect();
                return;
            }
        } else {
            if (socket == current) socket = null;
            current.cancel();
            recordSocketFailure(serverUrl);
            scheduleReconnect();
        }
    }

    private String deviceAddress() {
        try {
            WifiManager wifi = getApplicationContext().getSystemService(WifiManager.class);
            int address = wifi == null || wifi.getConnectionInfo() == null
                ? 0 : wifi.getConnectionInfo().getIpAddress();
            if (address == 0) return "";
            return (address & 0xff) + "."
                + ((address >> 8) & 0xff) + "."
                + ((address >> 16) & 0xff) + "."
                + ((address >> 24) & 0xff);
        } catch (Exception error) {
            Log.w(TAG, "could not read Wi-Fi address", error);
            return "";
        }
    }

    private void handleInlineReply(Intent intent) {
        android.os.Bundle results = RemoteInput.getResultsFromIntent(intent);
        CharSequence rawReply = results == null ? null : results.getCharSequence(REPLY_KEY);
        String reply = rawReply == null ? "" : rawReply.toString().trim();
        String agent = intent.getStringExtra(EXTRA_REPLY_AGENT);
        String session = intent.getStringExtra(EXTRA_REPLY_SESSION);
        if (reply.isEmpty() || agent == null || agent.trim().isEmpty()
            || session == null || session.trim().isEmpty()) {
            return;
        }
        if (reply.length() > 4000) {
            postAgentNotification(
                this,
                "Astmora",
                "回复没有发送：一条最多 4000 字",
                agent.trim(),
                session.trim()
            );
            return;
        }
        sendAgentReply(agent.trim(), session.trim(), reply);
    }

    public static boolean sendAgentReplyFromOverlay(
        Context context,
        String agent,
        String session,
        String reply
    ) {
        AstmoraBridgeService service = activeInstance;
        if (service == null || reply == null || reply.trim().isEmpty()) return false;
        String safeAgent = (agent == null || agent.trim().isEmpty()) ? "personal-assistant" : agent.trim();
        String safeSession = (session == null || session.trim().isEmpty()) ? "main" : session.trim();
        String requestId = "overlay-reply-" + UUID.randomUUID();
        JSONObject message = new JSONObject();
        JSONObject frame = new JSONObject();
        try {
            message.put("type", "send_agent_message_request")
                .put("requestId", requestId)
                .put("agentId", safeAgent)
                .put("session", safeSession)
                .put("text", reply.trim());
            frame.put("type", "session").put("message", message);
        } catch (Exception error) {
            return false;
        }
        WebSocket current = service.socket;
        boolean queued = current != null && current.send(frame.toString());
        if (queued) {
            synchronized (replyLock) {
                pendingReplyTargets.put(requestId, new String[]{safeAgent, safeSession});
                activeReplySessions.add(replyKey(safeAgent, safeSession));
            }
            AstmoraOverlayService.setAgentThinking(true);
        }
        return queued;
    }

    private void sendAgentReply(String agent, String session, String reply) {
        String requestId = "notification-reply-" + UUID.randomUUID();
        JSONObject message = new JSONObject();
        JSONObject frame = new JSONObject();
        try {
            message.put("type", "send_agent_message_request")
                .put("requestId", requestId)
                .put("agentId", agent)
                .put("session", session)
                .put("text", reply);
            frame.put("type", "session").put("message", message);
        } catch (Exception error) {
            Log.e(TAG, "notification reply frame failed", error);
            return;
        }

        WebSocket current = socket;
        boolean queued = current != null && current.send(frame.toString());
        if (!queued) {
            postAgentNotification(
                this,
                "Astmora",
                "回复没有发送：手机桥还没有连上服务器",
                agent,
                session
            );
            return;
        }
        synchronized (replyLock) {
            pendingReplyTargets.put(requestId, new String[]{agent, session});
            activeReplySessions.add(replyKey(agent, session));
        }
        postAgentNotification(this, "Astmora", "回复已提交，等待回答…", agent, session);
    }

    private static String safeStr(JSONObject obj, String key) {
        if (obj == null || obj.isNull(key)) return "";
        String value = obj.optString(key, "");
        return value == null ? "" : value.trim();
    }

    private static boolean shouldNotifyFromRouting(JSONObject raw) {
        JSONObject routing = raw == null ? null : raw.optJSONObject("routing");
        return routing == null || routing.optBoolean("should_notify", true);
    }

    private static int decisionNotificationId(String key) {
        return 0x20000000 | (key.hashCode() & 0x1fffffff);
    }

    private void handleQuickApprovalAction(Intent intent) {
        String approvalId = intent.getStringExtra(EXTRA_APPROVAL_ID);
        String decision = intent.getStringExtra(EXTRA_APPROVAL_DECISION);
        if (approvalId == null || approvalId.trim().isEmpty()
            || decision == null || decision.trim().isEmpty()) {
            return;
        }
        String cleanId = approvalId.trim();
        String cleanDecision = decision.trim();
        cancelDecisionNotification(this, "approval:" + cleanId);
        executor.execute(() -> {
            String base = apiBaseUrl();
            if (base.isEmpty()) {
                String fallback = ServerEndpointStore.INSTANCE.activeBaseUrl(this);
                base = fallback == null ? "" : fallback.trim();
            }
            if (base.isEmpty()) return;
            while (base.endsWith("/")) {
                base = base.substring(0, base.length() - 1);
            }
            try {
                JSONObject payload = new JSONObject();
                payload.put("decision", cleanDecision);
                RequestBody body = RequestBody.create(payload.toString(), JSON_MEDIA);
                Request req = new Request.Builder()
                    .url(base + "/api/security/approvals/" + Uri.encode(cleanId) + "/resolve")
                    .post(body)
                    .build();
                try (Response resp = client.newCall(req).execute()) {
                    if (!resp.isSuccessful()) {
                        Log.w(TAG, "quick approval resolve failed: " + resp.code());
                    }
                }
            } catch (Exception error) {
                Log.w(TAG, "quick approval resolve error", error);
            }
        });
    }

    private void handleApprovalEvent(JSONObject raw) {
        JSONObject ev = raw.optJSONObject("event");
        if (ev == null) return;
        String evType = safeStr(ev, "type");
        String approvalId = safeStr(ev, "approval_id");
        if (approvalId.isEmpty()) return;
        String key = "approval:" + approvalId;
        if ("approval_resolved".equals(evType)) {
            cancelDecisionNotification(this, key);
            return;
        }
        if (!"approval_required".equals(evType)) return;
        if (!shouldNotifyFromRouting(raw) || isUserViewingApp(this)) return;

        String agentId = safeStr(raw, "agent_id");
        String sessionId = safeStr(ev, "session_id");
        if (sessionId.isEmpty()) sessionId = "main";
        String toolName = safeStr(ev, "tool_name");
        String customTitle = safeStr(ev, "title");
        String headerTitle = customTitle.isEmpty()
            ? ("待你审批 · " + (toolName.isEmpty() ? "操作确认" : toolName))
            : customTitle;
        String summary = safeStr(ev, "summary");
        String reason = safeStr(ev, "reason");
        String detail = !summary.isEmpty() ? summary : reason;
        String agentLabel = displayAgentTitle(agentId, "");
        String body = detail.isEmpty() ? (agentLabel + " 需要你审批后继续") : (agentLabel + "：" + detail);

        List<Notification.Action> actions = new ArrayList<>();
        int stageTotal = ev.optInt("stage_total", 1);
        if (stageTotal <= 1) {
            Set<String> allowed = new HashSet<>();
            JSONArray allowedArr = ev.optJSONArray("allowed_decisions");
            if (allowedArr != null && allowedArr.length() > 0) {
                for (int i = 0; i < allowedArr.length(); i += 1) {
                    String item = allowedArr.optString(i, "").trim();
                    if (!item.isEmpty()) allowed.add(item);
                }
            } else {
                allowed.add("allow_once");
                allowed.add("deny");
            }
            if (allowed.contains("allow_once")) {
                actions.add(buildApprovalQuickAction(approvalId, "allow_once", "允许本次"));
            }
            if (allowed.contains("downgrade")) {
                String label = safeStr(ev, "downgrade_label");
                actions.add(buildApprovalQuickAction(
                    approvalId,
                    "downgrade",
                    label.isEmpty() ? "降级执行" : label
                ));
            }
            if (allowed.contains("deny")) {
                actions.add(buildApprovalQuickAction(approvalId, "deny", "拒绝"));
            }
        }

        postDecisionNotification(
            key,
            headerTitle,
            body,
            agentId,
            sessionId,
            "approval",
            approvalId,
            actions
        );
    }

    private void handleCredentialEvent(JSONObject raw) {
        JSONObject ev = raw.optJSONObject("event");
        if (ev == null) return;
        String evType = safeStr(ev, "type");
        String requestId = safeStr(ev, "request_id");
        if (requestId.isEmpty()) return;
        String key = "credential:" + requestId;
        if ("credential_resolved".equals(evType)) {
            cancelDecisionNotification(this, key);
            return;
        }
        if (!"credential_required".equals(evType)) return;
        if (!shouldNotifyFromRouting(raw) || isUserViewingApp(this)) return;

        String agentId = safeStr(raw, "agent_id");
        String sessionId = safeStr(ev, "session_id");
        if (sessionId.isEmpty()) sessionId = "main";
        String name = safeStr(ev, "name");
        if (name.isEmpty()) name = safeStr(ev, "credential_id");
        String title = name.isEmpty() ? "需要填写外部凭证" : ("需要填写凭证 · " + name);
        String reason = safeStr(ev, "reason");
        String agentLabel = displayAgentTitle(agentId, "");
        String body = reason.isEmpty() ? (agentLabel + " 等待你安全填写凭证") : (agentLabel + "：" + reason);
        postDecisionNotification(
            key,
            title,
            body,
            agentId,
            sessionId,
            "credential",
            requestId,
            java.util.Collections.emptyList()
        );
    }

    private Notification.Action buildApprovalQuickAction(
        String approvalId,
        String decision,
        String label
    ) {
        Intent resolveIntent = new Intent(this, AstmoraBridgeService.class);
        resolveIntent.setAction(ACTION_RESOLVE_APPROVAL);
        resolveIntent.putExtra(EXTRA_APPROVAL_ID, approvalId);
        resolveIntent.putExtra(EXTRA_APPROVAL_DECISION, decision);
        PendingIntent pending = PendingIntent.getService(
            this,
            ("resolve:" + approvalId + ":" + decision).hashCode() & 0x7fffffff,
            resolveIntent,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        return new Notification.Action.Builder(0, label, pending).build();
    }

    private void postDecisionNotification(
        String decisionKey,
        String title,
        String body,
        String agentId,
        String sessionId,
        String decisionKind,
        String decisionId,
        List<Notification.Action> actions
    ) {
        String cleanTitle = sanitizeNotificationText(title);
        String cleanBody = sanitizeNotificationText(body);
        if (cleanTitle.isEmpty()) cleanTitle = "待确认决策";
        if (cleanBody.isEmpty()) cleanBody = "需要你拍板或审批后继续";

        AstmoraOverlayService.showAgentNotification(
            this,
            cleanTitle,
            cleanBody,
            agentId,
            sessionId
        );

        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null || !manager.areNotificationsEnabled()) return;
        createDecisionNotificationChannel(this);

        int notifId = decisionNotificationId(decisionKey);
        synchronized (notificationDedupLock) {
            decisionNotificationIds.put(decisionKey, notifId);
        }

        Intent open = new Intent(this, MainActivity.class);
        open.setAction(Intent.ACTION_VIEW);
        open.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        if (!agentId.isEmpty()) open.putExtra(EXTRA_REPLY_AGENT, agentId);
        if (!sessionId.isEmpty()) open.putExtra(EXTRA_REPLY_SESSION, sessionId);
        open.putExtra(EXTRA_DECISION_KIND, decisionKind);
        open.putExtra(EXTRA_DECISION_ID, decisionId);
        PendingIntent openPending = PendingIntent.getActivity(
            this,
            ("decision:" + decisionKey).hashCode() & 0x7fffffff,
            open,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Notification.BigTextStyle style = new Notification.BigTextStyle()
            .setBigContentTitle(cleanTitle)
            .bigText(cleanBody);
        Notification.Builder builder = new Notification.Builder(this, DECISION_CHANNEL_ID);
        builder.setSmallIcon(R.drawable.ic_stat_astmora)
            .setColor(AstmoraOverlayService.OverlayTheme.brand(this))
            .setContentTitle(cleanTitle)
            .setContentText(cleanBody)
            .setCategory(Notification.CATEGORY_ALARM)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setGroup("astmora_decisions")
            .setStyle(style)
            .setPriority(Notification.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setContentIntent(openPending);
        for (Notification.Action action : actions) {
            builder.addAction(action);
        }
        manager.notify(notifId, builder.build());
    }

    private static void createDecisionNotificationChannel(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;
        NotificationChannel channel = new NotificationChannel(
            DECISION_CHANNEL_ID,
            "待确认决策",
            NotificationManager.IMPORTANCE_HIGH
        );
        channel.setDescription("需要你审批或选择的阻塞决策提醒");
        channel.setShowBadge(true);
        channel.enableVibration(true);
        channel.enableLights(true);
        manager.createNotificationChannel(channel);
    }

    private static void createGroupNotificationChannel(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;
        NotificationChannel channel = new NotificationChannel(
            GROUP_CHANNEL_ID,
            "群聊消息",
            NotificationManager.IMPORTANCE_HIGH
        );
        channel.setDescription("跨端协作群与产品体验群的新消息提醒");
        channel.setShowBadge(true);
        channel.enableVibration(true);
        channel.enableLights(true);
        manager.createNotificationChannel(channel);
    }

    private void handleGroupEvent(JSONObject raw) {
        String ev = safeStr(raw, "event");
        if (!"message".equals(ev) && !"join_request".equals(ev)) return;
        if (raw.optBoolean("self_sent", false)) return;
        String groupId = safeStr(raw, "group_id");
        if (groupId.isEmpty()) return;

        boolean muted = raw.optBoolean("muted", false);
        boolean mentionedMe = raw.optBoolean("mentioned_me", false);
        if (muted && !mentionedMe && !"join_request".equals(ev)) return;
        if (!shouldNotifyFromRouting(raw) || isUserViewingApp(this)) return;

        long seq = raw.optLong("seq", 0L);
        String dedupKey = "group:" + groupId + ":" + seq;
        long now = System.currentTimeMillis();
        synchronized (notificationDedupLock) {
            Long prev = recentNotificationTimestamps.get(dedupKey);
            if (prev != null && now - prev < NOTIFICATION_DEDUP_WINDOW_MS) {
                return;
            }
            recentNotificationTimestamps.put(dedupKey, now);
        }

        String groupName = safeStr(raw, "group_name");
        if (groupName.isEmpty()) groupName = "协作群聊";
        String senderName = safeStr(raw, "sender_name");
        String preview = safeStr(raw, "preview");
        if (preview.isEmpty()) {
            preview = "join_request".equals(ev) ? "有新成员申请加入群聊" : "收到一条新消息";
        }
        String title = mentionedMe ? ("[@你] " + groupName) : groupName;
        String body = senderName.isEmpty() ? preview : (senderName + ": " + preview);

        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null || !manager.areNotificationsEnabled()) return;
        createGroupNotificationChannel(this);

        Intent open = new Intent(this, MainActivity.class);
        open.setAction(Intent.ACTION_VIEW);
        open.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        open.putExtra(EXTRA_GROUP_ID, groupId);
        PendingIntent openPending = PendingIntent.getActivity(
            this,
            ("group:" + groupId).hashCode() & 0x7fffffff,
            open,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        int notifId = 0x30000000 | (groupId.hashCode() & 0x0fffffff);
        Notification.BigTextStyle style = new Notification.BigTextStyle()
            .setBigContentTitle(sanitizeNotificationText(title))
            .bigText(sanitizeNotificationText(body));
        Notification.Builder builder = new Notification.Builder(this, GROUP_CHANNEL_ID);
        builder.setSmallIcon(R.drawable.ic_stat_astmora)
            .setColor(AstmoraOverlayService.OverlayTheme.brand(this))
            .setContentTitle(sanitizeNotificationText(title))
            .setContentText(sanitizeNotificationText(body))
            .setCategory(Notification.CATEGORY_MESSAGE)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setGroup("astmora_groups")
            .setStyle(style)
            .setPriority(Notification.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setContentIntent(openPending);
        manager.notify(notifId, builder.build());
    }

    private void handleChoiceEvent(JSONObject raw) {
        String event = safeStr(raw, "event");
        JSONObject choice = raw.optJSONObject("choice");
        if (choice == null) return;
        String id = safeStr(choice, "id");
        String decisionKey = "choice:" + id;
        if ("updated".equals(event)) {
            AstmoraOverlayService.dismissChoiceOverlay(id);
            cancelDecisionNotification(this, decisionKey);
            return;
        }
        if (!"created".equals(event) || !"pending".equals(safeStr(choice, "status"))) return;
        boolean notify = shouldNotifyFromRouting(raw);
        if (notify && !isUserViewingApp(this)) {
            String agentId = safeStr(choice, "agent_id");
            String sessionId = safeStr(choice, "session_id");
            if (sessionId.isEmpty()) sessionId = "main";
            String rawAgentName = safeStr(choice, "agent_name");
            String agentLabel = rawAgentName.isEmpty() ? displayAgentTitle(agentId, "") : rawAgentName;
            String title = safeStr(choice, "title");
            if (title.isEmpty()) title = "待你选择";
            String prompt = safeStr(choice, "prompt");
            String body = prompt.isEmpty() ? (agentLabel + " 等待你拍板确认") : (agentLabel + "：" + prompt);
            postDecisionNotification(
                decisionKey,
                title,
                body,
                agentId,
                sessionId,
                "choice",
                id,
                java.util.Collections.emptyList()
            );
        }
        String delivery = safeStr(choice, "delivery");
        if (delivery.isEmpty()) delivery = "auto";
        boolean shouldShowOverlay = "overlay".equals(delivery)
            || ("auto".equals(delivery) && notify && !isUserViewingApp(this));
        if (shouldShowOverlay) {
            AstmoraOverlayService.showChoiceOverlay(this, choice);
        }
    }

    private void handleDeviceCommand(JSONObject raw) {
        String requestId = safeStr(raw, "requestId");
        String command = safeStr(raw, "command");
        if (requestId.isEmpty() || command.isEmpty()) return;
        final JSONObject args = raw.optJSONObject("arguments");
        ExecutorService pool = controlExecutor;
        AndroidControlExecutor engine = controlEngine;
        if (pool == null || engine == null) return;
        pool.execute(() -> {
            acquireActiveCommandLocks();
            org.json.JSONObject result;
            boolean ok;
            try {
                if ("screen.stream.start".equals(command)) {
                    String streamId = args != null ? args.optString("streamId", args.optString("stream_id", "")).trim() : "";
                    int fps = args != null ? args.optInt("fps", 60) : 60;
                    int bitrateBps = args != null ? args.optInt("bitrateBps", args.optInt("bitrate_bps", 12_000_000)) : 12_000_000;
                    int maxEdge = args != null ? args.optInt("maxEdge", args.optInt("max_edge", 1920)) : 1920;
                    int displayId = args != null ? Math.max(0, args.optInt("displayId", args.optInt("display_id", 0))) : 0;
                    boolean audioEnabled = args != null && args.optBoolean("audio", false);
                    List<String> lanUplinkUrls = new ArrayList<>();
                    if (args != null) {
                        JSONArray lanArr = args.optJSONArray("lanUplinkUrls");
                        if (lanArr != null) {
                            for (int i = 0; i < lanArr.length(); i++) {
                                String u = lanArr.optString(i, "").trim();
                                if (!u.isEmpty()) lanUplinkUrls.add(u);
                            }
                        }
                    }
                    String wsUrl;
                    synchronized (AstmoraBridgeService.this) {
                        wsUrl = serverUrl;
                    }
                    String token = wsUrl != null ? ServerEndpointStore.INSTANCE.tokenForUrl(wsUrl) : "";
                    result = MobileStreamUplink.start(AstmoraBridgeService.this, wsUrl, token, streamId, fps, bitrateBps, maxEdge, displayId, audioEnabled, lanUplinkUrls);
                    ok = result != null && result.optBoolean("ok", false);
                } else if ("screen.stream.stop".equals(command)) {
                    String streamId = args != null ? args.optString("streamId", args.optString("stream_id", "")).trim() : "";
                    MobileStreamUplink.stop(streamId);
                    result = new org.json.JSONObject();
                    result.put("ok", true);
                    ok = true;
                } else {
                    result = engine.execute(command, args);
                    ok = result != null && result.optBoolean("ok", true);
                }
            } catch (Throwable err) {
                ok = false;
                result = new org.json.JSONObject();
                try {
                    result.put("ok", false);
                    result.put("error", err.getMessage() != null ? err.getMessage() : err.getClass().getSimpleName());
                } catch (Throwable ignored) {
                }
            } finally {
                releaseActiveCommandLocks();
            }
            try {
                org.json.JSONObject reply = new org.json.JSONObject();
                reply.put("type", "device_result");
                reply.put("requestId", requestId);
                reply.put("ok", ok);
                reply.put("result", result != null ? result : new org.json.JSONObject());
                WebSocket current = socket;
                if (current != null) {
                    current.send(reply.toString());
                }
            } catch (Throwable sendErr) {
                Log.w(TAG, "device_result send failed for " + command, sendErr);
            }
        });
    }

    private void handleVoiceCallEvent(JSONObject raw) {
        String event = safeStr(raw, "event");
        JSONObject call = raw.optJSONObject("call");
        if (call == null) return;
        String callId = safeStr(call, "call_id");
        if (callId.isEmpty()) return;
        String agentId = safeStr(call, "agent_id");
        String agentName = safeStr(call, "agent_name");
        String sessionId = safeStr(call, "session_id");
        String reason = safeStr(call, "reason");
        String openingLine = safeStr(call, "opening_line");
        String urgency = safeStr(call, "urgency");
        String kind = safeStr(call, "kind");
        String groupId = safeStr(call, "group_id");
        String groupName = safeStr(call, "group_name");
        String roomId = safeStr(call, "room_id");
        int participantCount = call.optInt("participant_count", 0);
        IncomingCallController.handleWebSocketEvent(
            this,
            event,
            callId,
            agentId,
            agentName,
            sessionId,
            reason,
            openingLine,
            urgency,
            kind,
            groupId,
            groupName,
            roomId,
            participantCount
        );
    }

    private void handleSessionMessage(JSONObject raw) {
        String rawType = safeStr(raw, "type");
        if ("device_command".equals(rawType)) {
            handleDeviceCommand(raw);
            return;
        }
        if ("approval".equals(rawType)) {
            handleApprovalEvent(raw);
            return;
        }
        if ("credential_request".equals(rawType)) {
            handleCredentialEvent(raw);
            return;
        }
        if ("choice".equals(rawType)) {
            handleChoiceEvent(raw);
            return;
        }
        if ("group".equals(rawType)) {
            handleGroupEvent(raw);
            return;
        }
        if ("voice_call".equals(rawType)) {
            handleVoiceCallEvent(raw);
            return;
        }
        if (!"session".equals(rawType)) return;
        JSONObject message = raw.optJSONObject("message");
        if (message == null) return;
        String kind = message.optString("type");
        if ("send_agent_message_response".equals(kind)) {
            JSONObject payload = message.optJSONObject("payload");
            String requestId = payload == null ? "" : payload.optString("requestId");
            String[] target;
            synchronized (replyLock) {
                target = pendingReplyTargets.remove(requestId);
            }
            if (target == null || payload == null) return;
            if (payload.optBoolean("accepted", false)) return;
            String error = payload.optString("error", "服务器没有接受");
            postAgentNotification(
                this,
                "Astmora",
                "回复发送失败：" + error,
                target[0],
                target[1]
            );
            return;
        }

        if (!"agent_stream".equals(kind)) return;
        JSONObject payload = message.optJSONObject("payload");
        if (payload == null) return;
        String agent = payload.optString("agentId");
        String session = payload.optString("session");
        JSONObject event = payload.optJSONObject("event");
        if (event == null) return;
        String type = event.optString("type");
        boolean replay = payload.optBoolean("replay", false);
        boolean activeInlineReply;
        synchronized (replyLock) {
            activeInlineReply = activeReplySessions.contains(replyKey(agent, session));
        }

        if (!replay
            && !activeInlineReply
            && "turn_completed".equals(type)
            && isUserChatSession(session)) {
            if (!isUserViewingApp(this)) {
                String content = event.optString("content");
                String assistantEntryId = event.optString("assistantEntryId");
                if (!sanitizeNotificationText(content).isEmpty()) {
                    executor.execute(() -> maybeNotifyBackgroundReply(
                        agent,
                        session,
                        assistantEntryId,
                        content
                    ));
                }
            } else if (PROACTIVE_AGENT_ID.equals(agent) && isProactiveNotificationSession(session)) {
                executor.execute(this::catchUpPersonalAssistant);
            }
        }

        if (!activeInlineReply) return;
        if ("thinking".equals(type) || "delta".equals(type) || "tool_calls".equals(type)) {
            AstmoraOverlayService.setAgentThinking(true);
        } else if ("turn_completed".equals(type) || "turn_failed".equals(type) || "turn_canceled".equals(type)) {
            AstmoraOverlayService.setAgentThinking(false);
        }
        if ("turn_completed".equals(type)) {
            synchronized (replyLock) {
                activeReplySessions.remove(replyKey(agent, session));
            }
            postAgentNotification(
                this,
                displayAgentTitle(agent, ""),
                event.optString("content"),
                agent,
                session
            );
        } else if ("turn_failed".equals(type)) {
            synchronized (replyLock) {
                activeReplySessions.remove(replyKey(agent, session));
            }
            postAgentNotification(
                this,
                displayAgentTitle(agent, ""),
                "回答失败：" + event.optString("error", "未知错误"),
                agent,
                session
            );
        } else if ("turn_canceled".equals(type)) {
            synchronized (replyLock) {
                activeReplySessions.remove(replyKey(agent, session));
            }
            postAgentNotification(this, displayAgentTitle(agent, ""), "回答已停止。", agent, session);
        }
    }

    private void handleDisconnected() {
        Map<String, String[]> pending;
        synchronized (replyLock) {
            if (pendingReplyTargets.isEmpty()) return;
            pending = new HashMap<>(pendingReplyTargets);
            pendingReplyTargets.clear();
        }
        for (String[] target : pending.values()) {
            postAgentNotification(
                this,
                "Astmora",
                "回复状态未知：手机桥连接中断",
                target[0],
                target[1]
            );
        }
    }

    private static String replyKey(String agent, String session) {
        return agent + "\u0000" + session;
    }

    private static boolean isProactiveNotificationSession(String session) {
        return PROACTIVE_MAIN_SESSION.equals(session)
            || "user:personal-assistant".equals(session);
    }

    static boolean isUserChatSession(String session) {
        if (session == null) return false;
        String trimmed = session.trim();
        if (trimmed.isEmpty()) return false;
        return "main".equals(trimmed)
            || trimmed.startsWith("user:")
            || trimmed.startsWith("chat:")
            || trimmed.startsWith("fork:");
    }

    static boolean isProactiveAssistantEntry(String kind, String stop) {
        return "assistant".equals(kind)
            && stop != null
            && stop.startsWith("proactive:");
    }

    static boolean shouldNotifyBackgroundReplyTurn(
        String assistantStop,
        String triggerUserStop,
        String triggerUserText
    ) {
        String aStop = assistantStop == null ? "" : assistantStop.trim();
        if ("inbox".equals(aStop)) {
            // Instant busy-queue ack ("已放进这扇窗口的收件箱..."); wait for the actual answer.
            return false;
        }
        if (aStop.startsWith("proactive:")) {
            return true;
        }
        String uStop = triggerUserStop == null ? "" : triggerUserStop.trim();
        if (uStop.isEmpty()) {
            // Real user message from mobile/web/desktop/CLI/WeChat.
            return true;
        }
        if ("inbox".equals(uStop)) {
            // Queued user message that drained after an earlier busy turn finished.
            return triggerUserText != null && triggerUserText.contains("来自 user ");
        }
        // Internal system/coordinator/cleanup/agent-to-agent wakes do not notify the user.
        return false;
    }

    private void maybeNotifyBackgroundReply(
        String agent,
        String session,
        String assistantEntryId,
        String fallbackContent
    ) {
        if (serverUrl == null || isUserViewingApp(this)) return;
        NotificationManager notifications = getSystemService(NotificationManager.class);
        if (notifications == null || !notifications.areNotificationsEnabled()) return;

        String normalizedSession = (session == null || session.trim().isEmpty() || ("user:" + agent).equals(session.trim()))
            ? "main"
            : session.trim();
        String target = apiBaseUrl()
            + "/api/agent/" + android.net.Uri.encode(agent)
            + "/history?session_id=" + android.net.Uri.encode(normalizedSession)
            + "&limit=20";
        Request request = new Request.Builder()
            .url(target)
            .header("accept", "application/json")
            .get()
            .build();
        OkHttpClient journalClient = client.newBuilder()
            .readTimeout(8, TimeUnit.SECONDS)
            .build();
        boolean shouldNotify = true;
        String textToShow = fallbackContent;
        try (Response response = journalClient.newCall(request).execute()) {
            if (response.code() >= 200 && response.code() < 300) {
                String body = response.body() == null ? "" : response.body().string();
                JSONArray entries = parseHistoryArray(body);
                int assistantIndex = -1;
                if (assistantEntryId != null && !assistantEntryId.isEmpty()) {
                    for (int i = entries.length() - 1; i >= 0; i -= 1) {
                        JSONObject entry = entries.optJSONObject(i);
                        if (entry != null && assistantEntryId.equals(historyEntryId(entry))) {
                            assistantIndex = i;
                            break;
                        }
                    }
                }
                if (assistantIndex < 0) {
                    for (int i = entries.length() - 1; i >= 0; i -= 1) {
                        JSONObject entry = entries.optJSONObject(i);
                        if (entry != null && "assistant".equals(historyEntryRole(entry))) {
                            assistantIndex = i;
                            break;
                        }
                    }
                }
                if (assistantIndex >= 0) {
                    JSONObject assistantEntry = entries.optJSONObject(assistantIndex);
                    String assistantStop = assistantEntry == null ? "" : assistantEntry.optString("stop");
                    String entryText = assistantEntry == null ? "" : historyEntryText(assistantEntry);
                    if (!entryText.trim().isEmpty()) {
                        textToShow = entryText;
                    }
                    String triggerUserStop = "";
                    String triggerUserText = "";
                    for (int i = assistantIndex - 1; i >= 0; i -= 1) {
                        JSONObject prev = entries.optJSONObject(i);
                        if (prev != null && "user".equals(historyEntryRole(prev))) {
                            triggerUserStop = prev.optString("stop");
                            triggerUserText = historyEntryText(prev);
                            break;
                        }
                    }
                    shouldNotify = shouldNotifyBackgroundReplyTurn(
                        assistantStop,
                        triggerUserStop,
                        triggerUserText
                    );
                }
                JSONObject latest = entries.optJSONObject(entries.length() - 1);
                String latestId = latest == null ? "" : historyEntryId(latest);
                if (PROACTIVE_AGENT_ID.equals(agent)
                    && isProactiveNotificationSession(session)
                    && !latestId.isEmpty()) {
                    getSharedPreferences(NOTIFICATION_PREFS, Context.MODE_PRIVATE)
                        .edit()
                        .putString(NOTIFICATION_CURSOR, latestId)
                        .apply();
                }
            }
        } catch (Exception error) {
            Log.w(TAG, "background reply history check failed", error);
        }

        if (!shouldNotify || isUserViewingApp(this)) return;
        String cleanText = sanitizeNotificationText(textToShow);
        if (cleanText.isEmpty()) return;
        postAgentNotification(
            this,
            displayAgentTitle(agent, ""),
            cleanText,
            agent,
            session,
            agentNotificationId(agent, session)
        );
    }

    private void catchUpPersonalAssistant() {
        if (serverUrl == null) return;
        NotificationManager notifications = getSystemService(NotificationManager.class);
        if (notifications == null || !notifications.areNotificationsEnabled()) return;

        SharedPreferences preferences =
            getSharedPreferences(NOTIFICATION_PREFS, Context.MODE_PRIVATE);
        String cursor = preferences.getString(NOTIFICATION_CURSOR, "");
        String target = apiBaseUrl()
            + "/api/agent/" + android.net.Uri.encode(PROACTIVE_AGENT_ID)
            + "/history?session_id=" + android.net.Uri.encode(PROACTIVE_MAIN_SESSION)
            + "&limit=20";
        Request request = new Request.Builder()
            .url(target)
            .header("accept", "application/json")
            .get()
            .build();
        OkHttpClient journalClient = client.newBuilder()
            .readTimeout(10, TimeUnit.SECONDS)
            .build();
        try (Response response = journalClient.newCall(request).execute()) {
            if (response.code() < 200 || response.code() >= 300) {
                Log.w(TAG, "personal assistant history fetch failed: " + response.code());
                return;
            }
            String body = response.body() == null ? "" : response.body().string();
            JSONArray entries = parseHistoryArray(body);
            int start = entries.length();
            if (!cursor.isEmpty()) {
                for (int index = 0; index < entries.length(); index += 1) {
                    JSONObject entry = entries.optJSONObject(index);
                    if (entry != null && cursor.equals(historyEntryId(entry))) {
                        start = index + 1;
                        break;
                    }
                }
            }
            JSONObject latest = entries.optJSONObject(entries.length() - 1);
            String latestId = latest == null ? "" : historyEntryId(latest);
            if (start == entries.length()) {
                if (!latestId.isEmpty() && !latestId.equals(cursor)) {
                    preferences.edit().putString(NOTIFICATION_CURSOR, latestId).apply();
                }
                return;
            }
            JSONObject latestProactive = null;
            for (int index = start; index < entries.length(); index += 1) {
                JSONObject entry = entries.optJSONObject(index);
                if (entry == null) continue;
                if (isProactiveAssistantEntry(historyEntryRole(entry), entry.optString("stop"))) {
                    latestProactive = entry;
                }
            }
            if (latestProactive != null) {
                String cleanText = sanitizeNotificationText(historyEntryText(latestProactive));
                if (!cleanText.isEmpty()) {
                    postAgentNotification(
                        this,
                        displayAgentTitle(PROACTIVE_AGENT_ID, ""),
                        cleanText,
                        PROACTIVE_AGENT_ID,
                        PROACTIVE_MAIN_SESSION,
                        agentNotificationId(PROACTIVE_AGENT_ID, PROACTIVE_MAIN_SESSION)
                    );
                }
            }
            if (!latestId.isEmpty()) {
                preferences.edit().putString(NOTIFICATION_CURSOR, latestId).apply();
            }
        } catch (Exception error) {
            Log.w(TAG, "personal assistant catch-up failed", error);
        }
    }

    private static JSONArray parseHistoryArray(String body) {
        if (body == null || body.trim().isEmpty()) return new JSONArray();
        String trimmed = body.trim();
        try {
            if (trimmed.startsWith("{")) {
                JSONObject root = new JSONObject(trimmed);
                JSONArray arr = root.optJSONArray("history");
                if (arr != null) return arr;
                return new JSONArray();
            }
            return new JSONArray(trimmed);
        } catch (Exception ignored) {
            return new JSONArray();
        }
    }

    private static String historyEntryId(JSONObject entry) {
        String id = entry.optString("id");
        if (id != null && !id.isEmpty()) return id;
        long seq = entry.optLong("seq", -1L);
        return seq > 0L ? String.valueOf(seq) : "";
    }

    private static String historyEntryRole(JSONObject entry) {
        String kind = entry.optString("kind");
        if (kind != null && !kind.isEmpty()) return kind;
        return entry.optString("role");
    }

    private static String historyEntryText(JSONObject entry) {
        String text = entry.optString("text");
        if (text != null && !text.isEmpty()) return text;
        return entry.optString("content");
    }

    private String apiBaseUrl() {
        String value = serverUrl == null ? "" : serverUrl.trim();
        if (value.endsWith("/ws")) value = value.substring(0, value.length() - 3);
        if (value.startsWith("ws://")) return "http://" + value.substring(5);
        if (value.startsWith("wss://")) return "https://" + value.substring(6);
        return value;
    }

    static String displayAgentTitle(String agent, String requestedTitle) {
        String clean = requestedTitle == null ? "" : requestedTitle.trim();
        while (clean.startsWith("回复 ") || clean.startsWith("回复：") || clean.startsWith("回复:")) {
            clean = clean.substring(3).trim();
        }
        if ("私人助理主动关心".equals(clean)) {
            clean = "";
        }
        if (clean.isEmpty()
            || "Astmora".equalsIgnoreCase(clean)
            || "Astmora 回复".equals(clean)
            || "Astmora 消息".equals(clean)) {
            String id = agent == null ? "" : agent.trim();
            switch (id) {
                case "personal-assistant":
                    return "私人助理";
                case "phone-operator":
                    return "手机管理员";
                case "intelligence-hub":
                    return "智能中枢";
                case "programmer":
                    return "程序员";
                default:
                    return id.isEmpty() ? "Astmora 助手" : id;
            }
        }
        return clean;
    }

    static String sanitizeNotificationText(String value) {
        if (value == null) return "";
        String text = value.replace("\r\n", "\n").replace('\r', '\n');
        text = MD_CODE_FENCE.matcher(text).replaceAll("");
        text = MD_LINK.matcher(text).replaceAll("$1");
        text = MD_HEADING.matcher(text).replaceAll("");
        text = MD_BLOCKQUOTE.matcher(text).replaceAll("");
        text = MD_LIST_BULLET.matcher(text).replaceAll("· ");
        text = MD_BOLD_ASTERISK.matcher(text).replaceAll("$1");
        text = MD_BOLD_UNDERSCORE.matcher(text).replaceAll("$1");
        text = MD_STRIKE.matcher(text).replaceAll("$1");
        text = MD_INLINE_CODE.matcher(text).replaceAll("$1");
        text = MD_RECORD_ID_PAREN.matcher(text).replaceAll("");
        text = text.replace("**", "");
        String[] rawLines = text.split("\n", -1);
        StringBuilder compact = new StringBuilder(text.length());
        for (int i = 0; i < rawLines.length; i += 1) {
            if (i > 0) compact.append('\n');
            compact.append(rawLines[i].replaceAll("[ \\t]+$", ""));
        }
        text = MD_EXCESS_NEWLINES.matcher(compact.toString()).replaceAll("\n\n").trim();
        if (text.length() <= MAX_NOTIFICATION_CHARS) return text;
        int end = MAX_NOTIFICATION_CHARS - 1;
        if (Character.isHighSurrogate(text.charAt(end))) end -= 1;
        return text.substring(0, end).trim() + "…";
    }

    static boolean shouldSuppressDuplicateNotification(
        String agent,
        String cleanBody,
        long nowMs
    ) {
        if (cleanBody == null || cleanBody.isEmpty()) return false;
        if ("回复已提交，等待回答…".equals(cleanBody)) return false;
        String safeAgent = agent == null ? "" : agent.trim();
        String key = safeAgent + "\u0000" + cleanBody;
        synchronized (notificationDedupLock) {
            Iterator<Map.Entry<String, Long>> it = recentNotificationTimestamps.entrySet().iterator();
            while (it.hasNext()) {
                if (nowMs - it.next().getValue() > NOTIFICATION_DEDUP_WINDOW_MS) {
                    it.remove();
                }
            }
            Long previous = recentNotificationTimestamps.get(key);
            if (previous != null && nowMs - previous <= NOTIFICATION_DEDUP_WINDOW_MS) {
                return true;
            }
            recentNotificationTimestamps.put(key, nowMs);
            return false;
        }
    }

    static void clearRecentNotificationDedupForTest() {
        synchronized (notificationDedupLock) {
            recentNotificationTimestamps.clear();
        }
    }

    public static void postAgentNotification(
        Context context,
        String title,
        String body,
        String agent,
        String session
    ) {
        postAgentNotification(
            context,
            title,
            body,
            agent,
            session,
            agentNotificationId(agent, session)
        );
    }

    private static void postAgentNotification(
        Context context,
        String title,
        String body,
        String agent,
        String session,
        int notificationId
    ) {
        String safeAgent = (agent == null || agent.trim().isEmpty())
            ? PROACTIVE_AGENT_ID
            : agent.trim();
        String safeSession = (session == null || session.trim().isEmpty())
            ? "main"
            : session.trim();
        String displayTitle = displayAgentTitle(safeAgent, title);
        String cleanBody = sanitizeNotificationText(body);
        if (cleanBody.isEmpty()) return;
        if (shouldSuppressDuplicateNotification(safeAgent, cleanBody, System.currentTimeMillis())) {
            return;
        }
        if (!"回复已提交，等待回答…".equals(cleanBody)) {
            AstmoraOverlayService.showAgentNotification(
                context,
                displayTitle,
                cleanBody,
                safeAgent,
                safeSession
            );
        }
        NotificationManager manager =
            context.getSystemService(NotificationManager.class);
        if (manager == null || !manager.areNotificationsEnabled()) return;
        createAgentNotificationChannel(context);
        cleanupLegacyConversationShortcuts(context);
        synchronized (notificationDedupLock) {
            postedAgentNotificationIds.add(notificationId);
        }
        manager.notify(
            notificationId,
            buildAgentNotification(
                context,
                displayTitle,
                cleanBody,
                safeAgent,
                safeSession,
                true,
                false
            )
        );
    }

    private static Notification buildAgentNotification(
        Context context,
        String displayTitle,
        String cleanBody,
        String agent,
        String session,
        boolean allowReply,
        boolean onlyAlertOnce
    ) {
        Intent open = new Intent(context, MainActivity.class);
        open.setAction(Intent.ACTION_VIEW);
        open.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        open.putExtra(EXTRA_REPLY_AGENT, agent);
        open.putExtra(EXTRA_REPLY_SESSION, session);
        PendingIntent openPending = PendingIntent.getActivity(
            context,
            ("open:" + agent + ":" + session).hashCode() & 0x7fffffff,
            open,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Notification.BigTextStyle style = new Notification.BigTextStyle()
            .setBigContentTitle(displayTitle)
            .bigText(cleanBody);
        Notification.Builder builder = new Notification.Builder(context, AGENT_CHANNEL_ID);
        builder.setSmallIcon(R.drawable.ic_stat_astmora)
            .setColor(AstmoraOverlayService.OverlayTheme.brand(context))
            .setContentTitle(displayTitle)
            .setContentText(cleanBody)
            .setCategory(Notification.CATEGORY_MESSAGE)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setGroup("astmora_agent:" + agent)
            .setStyle(style)
            .setPriority(Notification.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setOnlyAlertOnce(onlyAlertOnce)
            .setContentIntent(openPending)
            .setNumber(1);
        if (allowReply) {
            builder.addAction(inlineReplyAction(context, agent, session, displayTitle));
        }
        return builder.build();
    }

    private static Notification.Action inlineReplyAction(
        Context context,
        String agent,
        String session,
        String displayTitle
    ) {
        Intent reply = new Intent(context, AstmoraBridgeService.class);
        reply.setAction(ACTION_INLINE_REPLY);
        reply.putExtra(EXTRA_REPLY_AGENT, agent);
        reply.putExtra(EXTRA_REPLY_SESSION, session);
        PendingIntent pending = PendingIntent.getService(
            context,
            ("inline:" + agent + ":" + session).hashCode() & 0x7fffffff,
            reply,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE
        );
        Notification.Action.Builder builder = new Notification.Action.Builder(
            android.R.drawable.ic_menu_send,
            "回复",
            pending
        )
            .addRemoteInput(
                new RemoteInput.Builder(REPLY_KEY)
                    .setLabel("回复 " + displayTitle)
                    .build()
            )
            .setAllowGeneratedReplies(true);
        if (Build.VERSION.SDK_INT >= 29) {
            builder.setSemanticAction(Notification.Action.SEMANTIC_ACTION_REPLY);
        }
        return builder.build();
    }

    private static void createAgentNotificationChannel(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;
        NotificationChannel channel = new NotificationChannel(
            AGENT_CHANNEL_ID,
            "智能体消息",
            NotificationManager.IMPORTANCE_HIGH
        );
        channel.setDescription("智能体的新消息提醒与快捷回复");
        channel.setShowBadge(true);
        channel.enableVibration(true);
        channel.enableLights(true);
        manager.createNotificationChannel(channel);
    }

    private static void cleanupLegacyConversationShortcuts(Context context) {
        if (staleShortcutsCleaned || Build.VERSION.SDK_INT < 30) return;
        staleShortcutsCleaned = true;
        ShortcutManager shortcuts = context.getSystemService(ShortcutManager.class);
        if (shortcuts == null) return;
        try {
            List<String> staleIds = new ArrayList<>();
            for (ShortcutInfo current : shortcuts.getDynamicShortcuts()) {
                String id = current.getId();
                if (id != null && (id.startsWith(LEGACY_SHORTCUT_PREFIX)
                    || id.startsWith(CONVERSATION_SHORTCUT_PREFIX))) {
                    staleIds.add(id);
                }
            }
            if (!staleIds.isEmpty()) {
                shortcuts.removeDynamicShortcuts(staleIds);
            }
        } catch (Exception ignored) {
            // Best-effort cleanup of stale shortcuts.
        }
    }

    private static int agentNotificationId(String agent, String session) {
        return (agent + "\u0000" + session).hashCode() & 0x7fffffff;
    }

    private void sendResult(WebSocket webSocket, String requestId, String connectionId,
                            boolean ok, JSONObject result) {
        try {
            JSONObject frame = new JSONObject();
            frame.put("type", "device_result");
            frame.put("requestId", requestId);
            frame.put("connectionId", connectionId);
            frame.put("ok", ok);
            frame.put(ok ? "result" : "error", result == null ? new JSONObject() : result);
            webSocket.send(frame.toString());
        } catch (Exception error) {
            Log.e(TAG, "result failed", error);
        }
    }

    private synchronized void scheduleReconnect() {
        if (socket != null || serverUrl == null || clientId == null) return;
        if (reconnectPending) return;
        boolean fastFailover = serverUrls.size() > 1
            && failedCandidatesInRound > 0
            && failedCandidatesInRound < serverUrls.size();
        long delay;
        if (fastFailover) {
            delay = 350L;
        } else {
            if (failedCandidatesInRound >= serverUrls.size()) {
                failedCandidatesInRound = 0;
            }
            retry = Math.min(retry + 1, 6);
            delay = Math.min(30000L, 1000L * (1L << Math.min(retry, 5)));
        }
        reconnectPending = true;
        executor.execute(() -> {
            try {
                Thread.sleep(delay);
            } catch (InterruptedException ignored) {
                return;
            } finally {
                reconnectPending = false;
            }
            connect();
        });
    }

    private void startNotification() {
        NotificationManager manager = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
        if (manager != null) {
            manager.deleteNotificationChannel(LEGACY_CHANNEL_ID);
            NotificationChannel channel = new NotificationChannel(
                CHANNEL_ID, "Astmora 后台服务", NotificationManager.IMPORTANCE_MIN);
            channel.setDescription("保持工作台连接与设备协同");
            channel.setShowBadge(false);
            channel.setLockscreenVisibility(Notification.VISIBILITY_SECRET);
            manager.createNotificationChannel(channel);
        }
        Notification.Builder builder = new Notification.Builder(this, CHANNEL_ID);
        builder.setContentTitle("Astmora 后台服务运行中")
            .setContentText("已连接工作台，随时响应消息与设备指令")
            .setSmallIcon(R.drawable.ic_stat_astmora)
            .setColor(BRAND_ACCENT_COLOR)
            .setGroup("astmora_background_service")
            .setVisibility(Notification.VISIBILITY_SECRET)
            .setOngoing(true);
        Notification notification = builder.build();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        } else {
            startForeground(NOTIFICATION_ID, notification);
        }
    }
}
