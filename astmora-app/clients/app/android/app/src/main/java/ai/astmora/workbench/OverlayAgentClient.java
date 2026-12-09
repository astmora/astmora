package ai.astmora.workbench;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

import okhttp3.Call;
import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;
import okio.BufferedSource;

/**
 * 悬浮副驾驶专用 AI 与跨端通信客户端。
 * 核心修复与增强：
 * 1. 自动为 :8000 直连端点推导同主机 :3000 网关上传通道（规避 :8000 裸写鉴权 403），并叠加端侧 ML Kit OCR 兜底与文本增强；
 * 2. 自动维护独立「悬浮副驾驶」分支会话窗口（POST /api/agent/{id}/windows），彻底消除硬编码未知 session 404 以及污染/阻塞主聊天会话的问题。
 */
public final class OverlayAgentClient {
    private static final String TAG = "OverlayAgentClient";
    private static final MediaType JSON_TYPE = MediaType.parse("application/json; charset=utf-8");
    private static final MediaType OCTET_TYPE = MediaType.parse("application/octet-stream");
    private static final String CHAT_UPLOAD_DIR = "projects/astmora";
    private static final String OVERLAY_WINDOW_TITLE = "悬浮副驾驶";
    private static final String SESSION_CACHE_PREFS = "astmora_overlay_sessions";

    /** 传入该标识时自动绑定/创建独立「悬浮副驾驶」会话窗口，不污染主会话且支持无冲突打断重发。 */
    public static final String OVERLAY_SESSION_AUTO = "overlay:auto";

    private static final OkHttpClient HTTP = new OkHttpClient.Builder()
        .connectTimeout(8, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .writeTimeout(30, TimeUnit.SECONDS)
        .build();

    private static final ExecutorService WORKER = Executors.newCachedThreadPool();
    private static volatile Handler mainHandler;

    private static Handler mainHandler() {
        Handler h = mainHandler;
        if (h == null) {
            h = new Handler(Looper.getMainLooper());
            mainHandler = h;
        }
        return h;
    }

    public interface StreamCallback {
        void onStatus(String status);
        void onDelta(String fullAnswer);
        void onDone(String finalAnswer);
        void onError(String message);
    }

    public interface SimpleCallback {
        void onSuccess(String message);
        void onError(String message);
    }

    public interface SuggestionsCallback {
        void onSuggestions(List<String> replies);
        void onError(String message);
    }

    public interface TranscribeCallback {
        void onResult(String text);
        void onUnavailable();
        void onError(String message);
    }

    /**
     * 调用 Astmora 服务端统一语音转写接口（/api/audio/transcriptions -> Qwen3-ASR 等）。
     */
    public static void transcribeAudio(
        Context context,
        byte[] audioBytes,
        String fileName,
        String mimeType,
        TranscribeCallback callback
    ) {
        final Context app = context.getApplicationContext();
        WORKER.execute(() -> {
            try {
                ServerEndpointStore.init(app);
                AudioTranscriptionResult res = WorkbenchApi.INSTANCE.transcribeAudioSync(
                    audioBytes,
                    isBlank(fileName) ? "voice.m4a" : fileName,
                    isBlank(mimeType) ? "audio/mp4" : mimeType
                );
                String text = res == null ? "" : safe(res.getText());
                mainHandler().post(() -> callback.onResult(text));
            } catch (AsrUnavailableException unavailable) {
                mainHandler().post(callback::onUnavailable);
            } catch (Throwable err) {
                Log.w(TAG, "transcribeAudio failed", err);
                String msg = err.getMessage();
                String clean = (msg != null && !msg.trim().isEmpty()) ? msg.trim() : readableError(err);
                mainHandler().post(() -> callback.onError(clean));
            }
        });
    }

    public static final class ActiveCall {
        private final AtomicBoolean cancelled = new AtomicBoolean(false);
        private volatile Call currentHttpCall;
        private final Context appContext;
        private final String agentId;
        private volatile String session;

        ActiveCall(Context context, String agentId, String session) {
            this.appContext = context.getApplicationContext();
            this.agentId = agentId;
            this.session = session;
        }

        void bind(Call call) {
            this.currentHttpCall = call;
            if (cancelled.get() && call != null) {
                call.cancel();
            }
        }

        void updateResolvedSession(String resolved) {
            if (!TextUtils.isEmpty(resolved)) {
                this.session = resolved;
            }
        }

        public String resolvedSession() {
            return session;
        }

        public boolean isCancelled() {
            return cancelled.get();
        }

        public void cancel() {
            if (!cancelled.compareAndSet(false, true)) return;
            Call c = currentHttpCall;
            if (c != null) c.cancel();
            String s = session;
            if (!TextUtils.isEmpty(s) && !s.startsWith("overlay:")) {
                stopAgent(appContext, agentId, s);
            }
        }
    }

    private OverlayAgentClient() {}

    /**
     * 发起流式请求（支持图片多模态上传 + 端侧 ML Kit OCR 双保险兜底 + 独立悬浮会话防冲突）。
     */
    public static ActiveCall streamChat(
        Context context,
        String agentId,
        String session,
        String prompt,
        Bitmap optionalImage,
        String imageLabel,
        StreamCallback callback
    ) {
        final Context app = context.getApplicationContext();
        final String safeAgent = isBlank(agentId) ? OverlayPreferences.quickAskAgent(app) : agentId.trim();
        final String requestedSession = isBlank(session) ? OVERLAY_SESSION_AUTO : session.trim();
        final ActiveCall handle = new ActiveCall(app, safeAgent, requestedSession);
        final Bitmap uploadCopy = (optionalImage != null && !optionalImage.isRecycled())
            ? safeCopyBitmap(optionalImage)
            : null;

        WORKER.execute(() -> {
            AstmoraOverlayService.setAgentThinking(true);
            try {
                boolean dedicatedOverlayWindow = requestedSession.startsWith("overlay:");
                String targetSession = dedicatedOverlayWindow
                    ? ensureOverlaySessionSync(app, safeAgent, false)
                    : requestedSession;
                handle.updateResolvedSession(targetSession);
                if (handle.isCancelled()) return;

                String outgoing = prompt == null ? "" : prompt.trim();
                if (uploadCopy != null) {
                    postStatus(callback, "正在识别并上传画面…");
                    String localOcr = AstmoraAccessibilityService.recognizeBitmapSync(uploadCopy, 2200L);
                    if (handle.isCancelled()) return;
                    String uploadedRef = uploadBitmapSync(app, uploadCopy, imageLabel);
                    if (handle.isCancelled()) return;

                    if (!isBlank(uploadedRef)) {
                        outgoing = composeImageMessage(outgoing, imageLabel, uploadedRef, localOcr);
                    } else if (!isBlank(localOcr)) {
                        postStatus(callback, "已通过端侧识字提取画面内容…");
                        outgoing = composeOcrFallbackMessage(outgoing, imageLabel, localOcr);
                    } else {
                        postError(callback, "画面上传受限且未识别到文字，请检查网络连接");
                        return;
                    }
                }
                if (isBlank(outgoing)) {
                    postError(callback, "请输入问题");
                    return;
                }
                postStatus(callback, "Astmora 思考中…");
                executeSseChatSync(app, safeAgent, targetSession, dedicatedOverlayWindow, outgoing, handle, callback);
            } catch (Exception error) {
                if (!handle.isCancelled()) {
                    Log.w(TAG, "streamChat failed", error);
                    postError(callback, readableError(error));
                }
            } finally {
                if (uploadCopy != null && !uploadCopy.isRecycled()) {
                    uploadCopy.recycle();
                }
                AstmoraOverlayService.setAgentThinking(false);
            }
        });
        return handle;
    }

    /**
     * 外部通知 AI 拟回复：请求 Agent 返回 3 条简短自然回复选项。
     */
    public static void suggestNotificationReplies(
        Context context,
        String appName,
        String sender,
        String messageBody,
        SuggestionsCallback callback
    ) {
        final Context app = context.getApplicationContext();
        String prompt = "你正在帮用户通过手机通知胶囊快速回复一条外部应用消息。\n"
            + "来源应用：" + safe(appName) + "\n"
            + "发件人：" + safe(sender) + "\n"
            + "消息内容：" + safe(messageBody) + "\n"
            + "请直接给出 3 条简洁自然的中文快捷回复，每行一条，不要编号、不要引号、不要解释，每条不超过 24 字。";

        String agent = OverlayPreferences.quickAskAgent(app);
        streamChat(app, agent, OVERLAY_SESSION_AUTO, prompt, null, null, new StreamCallback() {
            @Override
            public void onStatus(String status) {}

            @Override
            public void onDelta(String fullAnswer) {}

            @Override
            public void onDone(String finalAnswer) {
                List<String> parsed = parseReplySuggestions(finalAnswer);
                if (parsed.isEmpty()) {
                    mainHandler().post(() -> callback.onError("未生成可用回复建议"));
                } else {
                    mainHandler().post(() -> callback.onSuggestions(parsed));
                }
            }

            @Override
            public void onError(String message) {
                mainHandler().post(() -> callback.onError(message));
            }
        });
    }

    /**
     * 将文本或截屏图片推送到电脑/工作台（上传附件 + 直推电脑剪贴板或同步工作台）。
     */
    public static void relayToDesktop(
        Context context,
        String text,
        Bitmap optionalImage,
        String label,
        SimpleCallback callback
    ) {
        final Context app = context.getApplicationContext();
        final Bitmap copy = (optionalImage != null && !optionalImage.isRecycled())
            ? safeCopyBitmap(optionalImage)
            : null;
        WORKER.execute(() -> {
            try {
                String safeLabel = isBlank(label) ? "手机中转" : label.trim();
                StringBuilder body = new StringBuilder();
                body.append("[手机悬浮中转 → 电脑] ").append(safeLabel);
                if (!isBlank(text)) {
                    body.append("\n").append(text.trim());
                }
                String uploadedUrl = null;
                if (copy != null) {
                    uploadedUrl = uploadBitmapSync(app, copy, safeLabel + ".jpg");
                    if (isBlank(uploadedUrl)) {
                        String ocrFallback = AstmoraAccessibilityService.recognizeBitmapSync(copy, 2200L);
                        if (!isBlank(ocrFallback)) {
                            body.append("\n[截图端侧提取文字]\n").append(ocrFallback);
                        } else {
                            mainHandler().post(() -> callback.onError("图片未能上传到服务器"));
                            return;
                        }
                    } else {
                        body.append("\n附件 ").append(safeLabel).append(".jpg ").append(uploadedUrl);
                        body.append("\n![").append(safeLabel).append("](").append(uploadedUrl).append(")");
                    }
                }

                boolean deliveredToDevice = tryPushToDesktopDevice(app, text, uploadedUrl);
                if (!deliveredToDevice) {
                    String agent = OverlayPreferences.quickAskAgent(app);
                    String session = ensureOverlaySessionSync(app, agent, false);
                    String relayPrompt = body + "\n（系统备注：这是用户从手机悬浮中转站传到电脑的内容，请仅简短回复「已收到，可在电脑端复制或继续处理」。）";
                    boolean sent = AstmoraBridgeService.sendAgentReplyFromOverlay(app, agent, session, relayPrompt);
                    if (!sent) {
                        postChatFireAndForget(app, agent, session, relayPrompt);
                    }
                }
                mainHandler().post(() -> callback.onSuccess(
                    deliveredToDevice ? "已直传到电脑剪贴板" : "已同步到 Astmora 电脑工作台"
                ));
            } catch (Exception error) {
                Log.w(TAG, "relayToDesktop failed", error);
                mainHandler().post(() -> callback.onError(readableError(error)));
            } finally {
                if (copy != null && !copy.isRecycled()) copy.recycle();
            }
        });
    }

    public static void stopAgent(Context context, String agentId, String session) {
        if (context == null || isBlank(agentId)) return;
        final Context app = context.getApplicationContext();
        WORKER.execute(() -> {
            List<String> bases = candidateBaseUrls(app);
            JSONObject payload = new JSONObject();
            if (!isBlank(session)) payload.put("session", session);
            for (String base : bases) {
                Request req = new Request.Builder()
                    .url(base + "/api/agent/" + Uri.encode(agentId) + "/stop")
                    .post(RequestBody.create(payload.toString(), JSON_TYPE))
                    .build();
                try (Response resp = HTTP.newCall(req).execute()) {
                    if (resp.isSuccessful()) return;
                } catch (Exception ignored) {}
            }
        });
    }

    /**
     * 获取或创建专用的「悬浮副驾驶」分支窗口，彻底隔离悬浮翻译/轻聊流量，避免未知 session 404 与主会话 409 冲突。
     */
    private static synchronized String ensureOverlaySessionSync(
        Context context,
        String agentId,
        boolean forceRotate
    ) {
        SharedPreferences sp = context.getSharedPreferences(SESSION_CACHE_PREFS, Context.MODE_PRIVATE);
        String cacheKey = "win_" + agentId;
        if (!forceRotate) {
            String cached = sp.getString(cacheKey, "");
            if (!isBlank(cached)) {
                return cached;
            }
        } else {
            sp.edit().remove(cacheKey).apply();
        }

        List<String> bases = candidateBaseUrls(context);
        OkHttpClient quickHttp = HTTP.newBuilder().readTimeout(6, TimeUnit.SECONDS).build();

        // 1) 先检查该 Agent 下是否已有未关闭的「悬浮副驾驶」窗口，直接复用避免窗口膨胀
        if (!forceRotate) {
            for (String base : bases) {
                Request getReq = new Request.Builder()
                    .url(base + "/api/agent/" + Uri.encode(agentId))
                    .header("accept", "application/json")
                    .get()
                    .build();
                try (Response resp = quickHttp.newCall(getReq).execute()) {
                    if (!resp.isSuccessful() || resp.body() == null) continue;
                    String existing = findOpenOverlayWindowId(resp.body().string());
                    if (!isBlank(existing)) {
                        sp.edit().putString(cacheKey, existing).apply();
                        return existing;
                    }
                    break;
                } catch (Exception ignored) {}
            }
        }

        // 2) 创建独立「悬浮副驾驶」会话
        JSONObject createBody = new JSONObject();
        createBody.put("title", OVERLAY_WINDOW_TITLE);
        for (String base : bases) {
            Request postReq = new Request.Builder()
                .url(base + "/api/agent/" + Uri.encode(agentId) + "/sessions")
                .header("accept", "application/json")
                .post(RequestBody.create(createBody.toString(), JSON_TYPE))
                .build();
            try (Response resp = quickHttp.newCall(postReq).execute()) {
                if (!resp.isSuccessful() || resp.body() == null) continue;
                String created = findOpenOverlayWindowId(resp.body().string());
                if (!isBlank(created)) {
                    sp.edit().putString(cacheKey, created).apply();
                    return created;
                }
            } catch (Exception ignored) {}
        }

        return "main";
    }

    static String findOpenOverlayWindowId(String rawAgentViewJson) {
        if (isBlank(rawAgentViewJson)) return "";
        return WorkbenchApiKt.findOpenWindowByTitle(rawAgentViewJson, OVERLAY_WINDOW_TITLE);
    }

    /**
     * 为文件上传构造候选 Base URL 列表：
     * 若用户配置了直连 `:8000`（无 write-token 会返回 403 write_forbidden），优先派生同主机 `:3000` 网关地址完成鉴权上传。
     */
    static List<String> buildUploadCandidateUrls(List<String> rawBases) {
        Set<String> ordered = new LinkedHashSet<>();
        if (rawBases != null) {
            for (String raw : rawBases) {
                if (isBlank(raw)) continue;
                String clean = raw.trim().replaceAll("/+$", "");
                if (clean.endsWith(":8000")) {
                    ordered.add(clean.substring(0, clean.length() - 5) + ":3000");
                } else if (clean.contains(":8000/")) {
                    ordered.add(clean.replaceFirst(":8000/", ":3000/"));
                }
                ordered.add(clean);
            }
        }
        return new ArrayList<>(ordered);
    }

    private static boolean tryPushToDesktopDevice(Context context, String text, String uploadedUrl) {
        String content = !isBlank(text) ? text.trim() : uploadedUrl;
        if (isBlank(content)) return false;
        String myId = WorkbenchApi.INSTANCE.deviceId(context);
        for (String base : candidateBaseUrls(context)) {
            Request listReq = new Request.Builder()
                .url(base + "/api/devices")
                .header("accept", "application/json")
                .get()
                .build();
            try (Response listResp = HTTP.newCall(listReq).execute()) {
                if (!listResp.isSuccessful() || listResp.body() == null) continue;
                JSONObject root = new JSONObject(listResp.body().string());
                JSONArray devices = root.optJSONArray("devices");
                if (devices == null) continue;
                for (int i = 0; i < devices.length(); i++) {
                    JSONObject dev = devices.optJSONObject(i);
                    if (dev == null) continue;
                    String id = dev.optString("id", "");
                    String kind = dev.optString("kind", "");
                    boolean online = dev.optBoolean("online", false);
                    if (!online || id.isEmpty() || id.equals(myId)) continue;
                    if ("android".equals(kind)) continue;
                    JSONObject cmd = new JSONObject();
                    cmd.put("command", "clipboard.set");
                    JSONObject args = new JSONObject();
                    args.put("text", content);
                    cmd.put("arguments", args);
                    Request cmdReq = new Request.Builder()
                        .url(base + "/api/devices/" + Uri.encode(id) + "/command")
                        .post(RequestBody.create(cmd.toString(), JSON_TYPE))
                        .build();
                    try (Response cmdResp = HTTP.newCall(cmdReq).execute()) {
                        if (cmdResp.isSuccessful()) return true;
                    } catch (Exception ignored) {}
                }
            } catch (Exception ignored) {}
        }
        return false;
    }

    private static void postChatFireAndForget(Context context, String agent, String session, String message) throws IOException {
        JSONObject payload = new JSONObject();
        payload.put("message", message);
        payload.put("session", session);
        String device = WorkbenchApi.INSTANCE.deviceId(context);
        IOException last = null;
        for (String base : candidateBaseUrls(context)) {
            Request req = new Request.Builder()
                .url(base + "/api/agent/" + Uri.encode(agent) + "/chat")
                .header("accept", "text/event-stream")
                .header("x-astmora-device", device)
                .post(RequestBody.create(payload.toString(), JSON_TYPE))
                .build();
            OkHttpClient shortClient = HTTP.newBuilder().readTimeout(6, TimeUnit.SECONDS).build();
            try (Response resp = shortClient.newCall(req).execute()) {
                if (resp.isSuccessful()) {
                    ServerEndpointStore.INSTANCE.markSuccess(base, context);
                    return;
                }
            } catch (IOException err) {
                last = err;
            }
        }
        if (last != null) throw last;
    }

    private static void executeSseChatSync(
        Context context,
        String agent,
        String initialSession,
        boolean allowOverlayInterruptAndRotate,
        String message,
        ActiveCall handle,
        StreamCallback callback
    ) throws IOException {
        String activeSession = initialSession;
        boolean rotatedOnce = false;
        String device = WorkbenchApi.INSTANCE.deviceId(context);
        List<String> bases = candidateBaseUrls(context);
        if (bases.isEmpty()) {
            postError(callback, "未选择 Astmora 主机，请在「设置 › 主机切换」中选择");
            return;
        }

        IOException lastError = null;
        for (int idx = 0; idx < bases.size(); idx++) {
            String base = bases.get(idx);
            if (handle.isCancelled()) return;

            JSONObject payload = new JSONObject();
            payload.put("message", message);
            payload.put("session", activeSession);
            JSONArray attachmentPaths = extractDownloadPathsFromMessage(message);
            if (attachmentPaths.length() > 0) {
                payload.put("attachment_paths", attachmentPaths);
            }
            if (allowOverlayInterruptAndRotate
                && !"main".equals(activeSession)
                && !("user:" + agent).equals(activeSession)) {
                payload.put("interrupt", true);
            }

            Request req = new Request.Builder()
                .url(base + "/api/agent/" + Uri.encode(agent) + "/chat")
                .header("accept", "text/event-stream")
                .header("x-astmora-device", device)
                .post(RequestBody.create(payload.toString(), JSON_TYPE))
                .build();
            Call call = HTTP.newCall(req);
            handle.bind(call);
            try (Response response = call.execute()) {
                if (!response.isSuccessful() || response.body() == null) {
                    int code = response.code();
                    // 若悬浮专用窗口在网页端被手动关闭（404/400），自动重建一个新悬浮窗口并无感重试一次
                    if (allowOverlayInterruptAndRotate && !rotatedOnce && (code == 404 || code == 400)) {
                        rotatedOnce = true;
                        activeSession = ensureOverlaySessionSync(context, agent, true);
                        handle.updateResolvedSession(activeSession);
                        idx--;
                        continue;
                    }
                    if (idx < bases.size() - 1 && (code == 502 || code == 503 || code == 504)) {
                        ServerEndpointStore.INSTANCE.markFailed(base);
                        continue;
                    }
                    if (code == 409) {
                        postError(callback, "当前助理会话正在处理其他任务，请稍候再试");
                        return;
                    }
                    postError(callback, "服务器返回异常（HTTP " + code + "）");
                    return;
                }
                ServerEndpointStore.INSTANCE.markSuccess(base, context);
                BufferedSource source = response.body().source();
                StringBuilder accumulated = new StringBuilder();
                String finalContent = "";
                while (!handle.isCancelled()) {
                    String line = source.readUtf8Line();
                    if (line == null) break;
                    if (!line.startsWith("data:")) continue;
                    String jsonText = line.substring(5).trim();
                    if (jsonText.isEmpty() || "[DONE]".equals(jsonText)) continue;
                    JSONObject row;
                    try {
                        row = new JSONObject(jsonText);
                    } catch (Exception ignored) {
                        continue;
                    }
                    String event = row.optString("event", row.optString("type", ""));
                    String content = row.optString("content", row.optString("reply", ""));
                    String text = row.optString("text", row.optString("delta", ""));
                    if ("started".equals(event) || "turn_start".equals(event)) {
                        postStatus(callback, "Astmora 思考中…");
                    } else if ("thinking".equals(event) || "reasoning".equals(event) || "thinking_delta".equals(event)) {
                        postStatus(callback, "正在深度思考…");
                    } else if ("tools_started".equals(event) || "tool_calls".equals(event) || "tool_start".equals(event)) {
                        String toolName = row.optString("name", "工具");
                        postStatus(callback, "正在调用 " + toolName + "…");
                    } else if ("tool_finished".equals(event) || "tool_result".equals(event)) {
                        postStatus(callback, "正在整理结果…");
                    } else if ("delta".equals(event) || "answer_delta".equals(event) || "content_delta".equals(event)) {
                        String chunk = !text.isEmpty() ? text : content;
                        if (!chunk.isEmpty()) {
                            accumulated.append(chunk);
                            postDelta(callback, accumulated.toString());
                        }
                    } else if ("finished".equals(event) || "answer".equals(event) || "assistant".equals(event)
                        || "turn_completed".equals(event) || "turn_done".equals(event) || "done".equals(event)) {
                        String doneText = !content.isEmpty() ? content : text;
                        if (!doneText.isEmpty()) {
                            finalContent = doneText;
                            postDelta(callback, finalContent);
                        }
                    } else if ("stopped".equals(event) || "turn_canceled".equals(event)) {
                        postStatus(callback, "已停止生成");
                    } else if ("error".equals(event) || "turn_failed".equals(event)) {
                        String err = row.optString("message", row.optString("error", "回答失败"));
                        postError(callback, err);
                        return;
                    }
                }
                if (handle.isCancelled()) return;
                String answer = !isBlank(finalContent) ? finalContent : accumulated.toString().trim();
                if (answer.isEmpty()) {
                    answer = "已完成，暂无文本输出。";
                }
                postDone(callback, answer);
                return;
            } catch (IOException error) {
                lastError = error;
                ServerEndpointStore.INSTANCE.markFailed(base);
                if (handle.isCancelled()) return;
            }
        }
        if (!handle.isCancelled()) {
            postError(callback, lastError != null ? readableError(lastError) : "无法连接 Astmora 服务器");
        }
    }

    private static String uploadBitmapSync(Context context, Bitmap bitmap, String rawName) {
        Bitmap scaled = scaleDownIfNeeded(bitmap, 1440);
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        scaled.compress(Bitmap.CompressFormat.JPEG, 85, out);
        if (scaled != bitmap && !scaled.isRecycled()) scaled.recycle();
        byte[] bytes = out.toByteArray();

        String safeName = isBlank(rawName) ? "overlay-shot.jpg" : rawName.trim();
        if (!safeName.toLowerCase().endsWith(".jpg") && !safeName.toLowerCase().endsWith(".png")) {
            safeName = safeName + ".jpg";
        }
        String storedName = System.currentTimeMillis() + "-"
            + UUID.randomUUID().toString().replace("-", "").substring(0, 8)
            + "-" + safeName.replaceAll("[^a-zA-Z0-9._-]", "_");
        String query = "path=" + Uri.encode(CHAT_UPLOAD_DIR)
            + "&name=" + Uri.encode(storedName)
            + "&idempotency_key=" + Uri.encode(UUID.randomUUID().toString());

        List<String> uploadBases = buildUploadCandidateUrls(candidateBaseUrls(context));
        OkHttpClient uploadClient = HTTP.newBuilder()
            .connectTimeout(4, TimeUnit.SECONDS)
            .readTimeout(15, TimeUnit.SECONDS)
            .build();

        for (String base : uploadBases) {
            Request req = new Request.Builder()
                .url(base + "/api/files/upload?" + query)
                .header("accept", "application/json")
                .post(RequestBody.create(bytes, OCTET_TYPE))
                .build();
            try (Response resp = uploadClient.newCall(req).execute()) {
                if (!resp.isSuccessful() || resp.body() == null) continue;
                JSONObject json = new JSONObject(resp.body().string());
                JSONObject entry = json.optJSONObject("entry");
                String path = entry == null ? "" : entry.optString("path", "");
                if (!path.isEmpty()) {
                    return "/api/files/download?path=" + Uri.encode(path);
                }
            } catch (Exception ignored) {
                // 不因派生 :3000 不可达而污染主聊天 :8000 健康度
            }
        }
        return "";
    }

    static JSONArray extractDownloadPathsFromMessage(String message) {
        JSONArray out = new JSONArray();
        if (isBlank(message)) return out;
        String marker = "/api/files/download?path=";
        Set<String> seen = new LinkedHashSet<>();
        int idx = 0;
        while ((idx = message.indexOf(marker, idx)) >= 0) {
            int start = idx + marker.length();
            int end = start;
            while (end < message.length()) {
                char ch = message.charAt(end);
                if (Character.isWhitespace(ch) || ch == ')' || ch == ']' || ch == '"' || ch == '\'' || ch == '<' || ch == '>' || ch == '&') {
                    break;
                }
                end += 1;
            }
            String raw = message.substring(start, end);
            String decoded = Uri.decode(raw);
            if (decoded != null) {
                String trimmed = decoded.trim();
                if (!trimmed.isEmpty() && seen.add(trimmed)) {
                    out.put(trimmed);
                }
            }
            idx = end;
        }
        return out;
    }

    private static String composeImageMessage(String prompt, String label, String downloadUrl, String ocrText) {
        String safeLabel = isBlank(label) ? "屏幕截图" : label.trim();
        StringBuilder sb = new StringBuilder();
        if (!isBlank(prompt)) {
            sb.append(prompt.trim()).append('\n');
        }
        sb.append("附件 ").append(safeLabel).append(' ').append(downloadUrl).append('\n');
        sb.append("![").append(safeLabel.replace("[", "").replace("]", "")).append("](").append(downloadUrl).append(')');
        if (!isBlank(ocrText)) {
            String trimmedOcr = ocrText.length() > 2800 ? ocrText.substring(0, 2800) + "…" : ocrText;
            sb.append("\n\n[端侧 OCR 实测提取画面文字参考]\n").append(trimmedOcr);
        }
        return sb.toString();
    }

    private static String composeOcrFallbackMessage(String prompt, String label, String ocrText) {
        String safeLabel = isBlank(label) ? "当前画面" : label.trim();
        String trimmedOcr = ocrText.length() > 3200 ? ocrText.substring(0, 3200) + "…" : ocrText;
        StringBuilder sb = new StringBuilder();
        if (!isBlank(prompt)) {
            sb.append(prompt.trim()).append("\n\n");
        }
        sb.append("以下是从手机「").append(safeLabel).append("」端侧 OCR 识别提取的全部可见文字：\n")
            .append(trimmedOcr);
        return sb.toString();
    }

    private static List<String> candidateBaseUrls(Context context) {
        ServerEndpointStore.init(context);
        List<ServerEndpoint> endpoints = ServerEndpointStore.INSTANCE.candidateEndpoints(context);
        List<String> urls = new ArrayList<>();
        for (ServerEndpoint ep : endpoints) {
            if (ep != null && !isBlank(ep.getBaseUrl())) {
                urls.add(ep.getBaseUrl());
            }
        }
        if (urls.isEmpty()) {
            String fallback = ServerEndpointStore.INSTANCE.activeBaseUrl(context);
            if (!isBlank(fallback)) urls.add(fallback);
        }
        return urls;
    }

    static List<String> parseReplySuggestions(String raw) {
        List<String> result = new ArrayList<>();
        if (isBlank(raw)) return result;
        for (String line : raw.split("\n")) {
            String clean = line.trim()
                .replaceFirst("^[0-9]+[.)、\\s]+", "")
                .replaceFirst("^[-*•]+\\s*", "")
                .replaceAll("^[\"「『]|[\"」』]$", "")
                .trim();
            if (!clean.isEmpty() && clean.length() <= 40) {
                result.add(clean);
                if (result.size() >= 3) break;
            }
        }
        return result;
    }

    private static Bitmap safeCopyBitmap(Bitmap src) {
        try {
            return src.copy(Bitmap.Config.ARGB_8888, false);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static Bitmap scaleDownIfNeeded(Bitmap bitmap, int maxLongEdge) {
        int w = bitmap.getWidth();
        int h = bitmap.getHeight();
        int longest = Math.max(w, h);
        if (longest <= maxLongEdge) return bitmap;
        float ratio = maxLongEdge / (float) longest;
        return Bitmap.createScaledBitmap(
            bitmap,
            Math.max(1, Math.round(w * ratio)),
            Math.max(1, Math.round(h * ratio)),
            true
        );
    }

    private static boolean isBlank(String value) {
        return value == null || value.trim().isEmpty();
    }

    private static String safe(String value) {
        return value == null ? "" : value.trim();
    }

    private static String readableError(Throwable error) {
        if (error == null) return "连接服务器失败";
        String msg = error.getMessage();
        if (msg != null && !msg.trim().isEmpty()) {
            if (msg.contains("Failed to connect") || msg.contains("Unable to resolve")) {
                return "无法连接 Astmora 服务器，请检查网络";
            }
            if (msg.contains("timeout") || msg.contains("Timed out")) {
                return "服务器响应超时";
            }
        }
        return "请求未能完成，请稍后重试";
    }

    private static void postStatus(StreamCallback cb, String status) {
        if (cb != null) mainHandler().post(() -> cb.onStatus(status));
    }

    private static void postDelta(StreamCallback cb, String text) {
        if (cb != null) mainHandler().post(() -> cb.onDelta(text));
    }

    private static void postDone(StreamCallback cb, String text) {
        if (cb != null) mainHandler().post(() -> cb.onDone(text));
    }

    private static void postError(StreamCallback cb, String message) {
        if (cb != null) mainHandler().post(() -> cb.onError(message));
    }
}
