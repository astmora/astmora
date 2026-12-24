package ai.astmora.control;

import android.content.Context;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Process;
import android.util.Log;
import android.view.KeyEvent;
import android.view.Surface;
import java.io.BufferedOutputStream;
import java.io.BufferedReader;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONObject;

/**
 * 纯 Java 硬件 H.264 推流引擎（运行在 UID 2000 `AstmoraShellHostMain` 内，零 JNI / 零 `.so`）：
 * - 主屏（displayId == 0）：免录屏授权弹窗直接通过 `ShellDisplayControl.createMirrorDisplay` 零拷贝送入硬件 `MediaCodec` Surface；
 * - 平行虚拟屏（displayId > 0）：直接通过 `VirtualDisplay.setSurface` 将目标虚拟屏零拷贝送入独立硬件 `MediaCodec` Surface，断流自动恢复 `ImageReader`；
 * - 按 `displayId` 独立管理会话生命周期，主屏与多个平行虚拟屏可并发硬件 H.264 推流，互不抢占；
 * - 直接输出与 `astmora-control` 兼容的 `0x02` 二进制 H.264 Annex-B 帧（IDR 自动前置 SPS/PPS）；
 * - 自动监听屏幕旋转/尺寸变更并热重建编码器；同一条回环 TCP 连接双向接收 `KEYFRAME`、`BITRATE`、`INPUT`（零延迟原生触控注入）。
 */
final class ShellH264Streamer {
    private static final String TAG = "AstmoraShellH264";

    private static final byte FRAME_TYPE_META = 0x01;
    private static final byte FRAME_TYPE_H264 = 0x02;
    private static final byte FRAME_TYPE_ERROR = 0x03;
    private static final byte FRAME_TYPE_AUDIO = 0x04;

    private static final byte WS_BIN_H264_MAGIC = 0x02;
    private static final byte WS_BIN_AUDIO_MAGIC = 0x03;
    private static final byte AUDIO_CODEC_PCM16LE = 0x01;
    private static final byte VIDEO_FLAG_KEYFRAME = 0x01;
    private static final int H264_HEADER_BYTES = 14;
    private static final int AUDIO_HEADER_BYTES = 16;
    private static final long KEYFRAME_COOLDOWN_MS = 350L;
    private static final ConcurrentHashMap<Integer, AtomicBoolean> ACTIVE_SESSIONS = new ConcurrentHashMap<>();
    private static final ConcurrentHashMap<Integer, Object> SESSION_LOCKS = new ConcurrentHashMap<>();
    interface InputCallback {
        void onInputJson(int displayId, JSONObject payload, int physW, int physH);
    }

    interface VirtualDisplayHost {
        /** Returns {width, height, dpi, generation} or null if virtual display is no longer alive. */
        int[] queryVirtualDisplaySpec(int displayId);

        /** Attaches hardware encoder Surface directly to the target VirtualDisplay. */
        boolean attachVirtualDisplaySurface(int displayId, Surface surface, int width, int height);

        /** Restores the target VirtualDisplay back to its ImageReader surface if still owning `surface`. */
        void detachVirtualDisplaySurface(int displayId, Surface surface);

        /** Triggers SurfaceFlinger to emit an initial frame immediately. */
        void pokeVirtualDisplay(int displayId);

        /** Keeps virtual display session active while streamed. */
        void touchVirtualDisplay(int displayId);
    }

    private ShellH264Streamer() {}

    static void stopActiveIfAny() {
        List<AtomicBoolean> stops = new ArrayList<>(ACTIVE_SESSIONS.values());
        ACTIVE_SESSIONS.clear();
        for (AtomicBoolean stop : stops) {
            if (stop != null) {
                stop.set(true);
            }
        }
    }

    static void stopDisplay(int displayId) {
        AtomicBoolean prev = ACTIVE_SESSIONS.remove(displayId);
        if (prev != null) {
            prev.set(true);
        }
    }

    static void runSession(
            Context ctx,
            String paramsJson,
            BufferedReader cmdReader,
            OutputStream rawOut,
            InputCallback inputCallback,
            VirtualDisplayHost vdHost) {
        int reqFps = 60;
        int reqBitrate = 12_000_000;
        int reqMaxEdge = 1920;
        int reqDisplayId = 0;
        boolean initAudioEnabled = false;
        try {
            if (paramsJson != null && !paramsJson.isEmpty()) {
                JSONObject opts = new JSONObject(paramsJson);
                reqFps = clamp(opts.optInt("fps", 60), 15, 120);
                reqBitrate = clamp(opts.optInt("bitrateBps", opts.optInt("bitrate_bps", 12_000_000)), 1_000_000, 32_000_000);
                reqMaxEdge = clamp(opts.optInt("maxEdge", opts.optInt("max_edge", 1920)), 720, 3200);
                reqDisplayId = Math.max(0, opts.optInt("displayId", opts.optInt("display_id", 0)));
                initAudioEnabled = opts.optBoolean("audio", false);
            }
        } catch (Throwable ignored) {
        }
        final int targetDisplayId = reqDisplayId;
        final boolean isVirtual = targetDisplayId > 0;

        final AtomicBoolean stop = new AtomicBoolean(false);
        AtomicBoolean prev = ACTIVE_SESSIONS.put(targetDisplayId, stop);
        if (prev != null) {
            prev.set(true);
        }
        final Object sessionLock = SESSION_LOCKS.computeIfAbsent(targetDisplayId, k -> new Object());
        synchronized (sessionLock) {
            runSessionLocked(
                    ctx,
                    targetDisplayId,
                    isVirtual,
                    reqFps,
                    reqBitrate,
                    reqMaxEdge,
                    initAudioEnabled,
                    stop,
                    cmdReader,
                    rawOut,
                    inputCallback,
                    vdHost);
        }
    }

    private static void runSessionLocked(
            Context ctx,
            int targetDisplayId,
            boolean isVirtual,
            int reqFps,
            int reqBitrate,
            int reqMaxEdge,
            boolean initAudioEnabled,
            AtomicBoolean stop,
            BufferedReader cmdReader,
            OutputStream rawOut,
            InputCallback inputCallback,
            VirtualDisplayHost vdHost) {
        if (stop.get()) {
            ACTIVE_SESSIONS.remove(targetDisplayId, stop);
            return;
        }
        final DataOutputStream out = new DataOutputStream(new BufferedOutputStream(rawOut, 65536));
        final Object outLock = new Object();
        final AtomicBoolean audioEnabled = new AtomicBoolean(false);
        final ShellVirtualAudioMuter.AudioFrameConsumer audioConsumer =
                (pcm, len, sampleRate, channels, ptsUs) -> {
                    if (stop.get() || !audioEnabled.get() || len <= 0) {
                        return;
                    }
                    try {
                        byte[] pkt = buildWsAudioPacket(sampleRate, channels, ptsUs, pcm, len);
                        writeRecord(outLock, out, FRAME_TYPE_AUDIO, pkt);
                    } catch (Throwable ignored) {
                    }
                };
        final Runnable enableAudio = () -> {
            if (audioEnabled.compareAndSet(false, true)) {
                if (isVirtual) {
                    ShellVirtualAudioMuter.addVirtualAudioConsumer(audioConsumer);
                } else {
                    ShellVirtualAudioMuter.startMainAudioCapture(ctx, audioConsumer);
                }
            }
        };
        final Runnable disableAudio = () -> {
            if (audioEnabled.compareAndSet(true, false)) {
                if (isVirtual) {
                    ShellVirtualAudioMuter.removeVirtualAudioConsumer(audioConsumer);
                } else {
                    ShellVirtualAudioMuter.stopMainAudioCapture(audioConsumer);
                }
            }
        };
        if (initAudioEnabled) {
            enableAudio.run();
        }

        // Ensure logical compositor is awake for physical display mirroring.
        if (!isVirtual && !ShellDisplayControl.isInteractive()) {
            try {
                new ShellInputInjector(ctx).injectKeyPress(KeyEvent.KEYCODE_WAKEUP, 0);
                Thread.sleep(100L);
            } catch (Throwable ignored) {
            }
        }

        final AtomicBoolean displayChanged = new AtomicBoolean(false);
        final AtomicBoolean keyframeRequested = new AtomicBoolean(false);
        final long[] lastKeyframeAtMs = new long[] { 0L };
        final AtomicReference<Integer> pendingBitrate = new AtomicReference<>(null);
        final Object codecLock = new Object();
        final AtomicReference<MediaCodec> activeCodecRef = new AtomicReference<>(null);
        final int[] curPhysDims = new int[] { 1080, 2400 };

        HandlerThread dispThread = new HandlerThread("astmora-h264-disp-d" + targetDisplayId);
        dispThread.start();
        Handler dispHandler = new Handler(dispThread.getLooper());
        Object displayListener = ShellDisplayControl.registerDisplayListenerForId(
                targetDisplayId, dispHandler, () -> displayChanged.set(true));
        final java.util.concurrent.LinkedBlockingQueue<JSONObject> discreteInputQueue =
                new java.util.concurrent.LinkedBlockingQueue<>(64);
        final AtomicReference<JSONObject> latestTouchMove = new AtomicReference<>(null);
        final Object inputWake = new Object();
        Thread inputThread = new Thread(() -> {
            try {
                Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY);
            } catch (Throwable ignored) {
            }
            while (!stop.get()) {
                JSONObject next = discreteInputQueue.poll();
                if (next == null) {
                    next = latestTouchMove.getAndSet(null);
                }
                if (next == null) {
                    synchronized (inputWake) {
                        if (!stop.get() && discreteInputQueue.isEmpty() && latestTouchMove.get() == null) {
                            try {
                                inputWake.wait(1000L);
                            } catch (InterruptedException ignored) {
                            }
                        }
                    }
                    continue;
                }
                try {
                    if (inputCallback != null) {
                        inputCallback.onInputJson(targetDisplayId, next, curPhysDims[0], curPhysDims[1]);
                    }
                } catch (Throwable t) {
                    Log.w(TAG, "stream input error (d" + targetDisplayId + "): " + t.getMessage());
                }
            }
        }, "astmora-h264-in-d" + targetDisplayId);
        inputThread.setDaemon(true);
        inputThread.start();

        Thread cmdThread = new Thread(() -> {
            try {
                String line;
                while (!stop.get() && (line = cmdReader.readLine()) != null) {
                    String trimmed = line.trim();
                    if (trimmed.isEmpty()) continue;
                    if ("STOP".equalsIgnoreCase(trimmed)) {
                        stop.set(true);
                        break;
                    } else if ("KEYFRAME".equalsIgnoreCase(trimmed)) {
                        long nowKf = System.currentTimeMillis();
                        boolean applied = false;
                        synchronized (codecLock) {
                            MediaCodec live = activeCodecRef.get();
                            if (live != null && nowKf - lastKeyframeAtMs[0] >= KEYFRAME_COOLDOWN_MS) {
                                try {
                                    Bundle kp = new Bundle();
                                    kp.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
                                    live.setParameters(kp);
                                    lastKeyframeAtMs[0] = nowKf;
                                    applied = true;
                                } catch (Throwable ignored) {
                                }
                            }
                        }
                        // Never silently drop a keyframe request during cooldown: defer it to the
                        // encoder loop so it executes as soon as the cooldown window expires.
                        if (!applied) {
                            keyframeRequested.set(true);
                        }
                    } else if ("AUDIO ON".equalsIgnoreCase(trimmed)) {
                        enableAudio.run();
                    } else if ("AUDIO OFF".equalsIgnoreCase(trimmed)) {
                        disableAudio.run();
                    } else if (trimmed.startsWith("BITRATE ")) {
                        try {
                            int bps = clamp(Integer.parseInt(trimmed.substring(8).trim()), 500_000, 32_000_000);
                            pendingBitrate.set(bps);
                            synchronized (codecLock) {
                                MediaCodec live = activeCodecRef.get();
                                if (live != null) {
                                    try {
                                        Bundle bp = new Bundle();
                                        bp.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bps);
                                        live.setParameters(bp);
                                    } catch (Throwable ignored) {
                                    }
                                }
                            }
                        } catch (Throwable ignored) {
                        }
                    } else if (trimmed.startsWith("INPUT ")) {
                        try {
                            JSONObject payload = new JSONObject(trimmed.substring(6).trim());
                            String op = payload.optString("operation", payload.optString("action", "")).trim();
                            if ("touch_move".equalsIgnoreCase(op)) {
                                latestTouchMove.set(payload);
                            } else {
                                latestTouchMove.set(null);
                                if (!discreteInputQueue.offer(payload)) {
                                    discreteInputQueue.poll();
                                    discreteInputQueue.offer(payload);
                                }
                            }
                            synchronized (inputWake) {
                                inputWake.notify();
                            }
                        } catch (Throwable t) {
                            Log.w(TAG, "stream input parse error (d" + targetDisplayId + "): " + t.getMessage());
                        }
                    }
                }
            } catch (Throwable ignored) {
            } finally {
                stop.set(true);
            }
        }, "astmora-h264-cmd-d" + targetDisplayId);
        cmdThread.setDaemon(true);
        cmdThread.start();

        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY);
        } catch (Throwable ignored) {
        }

        int activeBitrate = reqBitrate;
        try {
            while (!stop.get()) {
                int specW;
                int specH;
                int specDpi;
                int specGen = 0;

                if (isVirtual) {
                    if (vdHost == null) {
                        throw new IllegalStateException("virtual_display_host_unavailable");
                    }
                    int[] vspec = vdHost.queryVirtualDisplaySpec(targetDisplayId);
                    if (vspec == null || vspec.length < 4) {
                        throw new IllegalStateException("virtual_display_closed:" + targetDisplayId);
                    }
                    specW = vspec[0];
                    specH = vspec[1];
                    specDpi = vspec[2];
                    specGen = vspec[3];
                } else {
                    ShellDisplayControl.DisplaySpec spec = ShellDisplayControl.queryDisplaySpec();
                    specW = spec.width;
                    specH = spec.height;
                    specDpi = spec.dpi;
                }
                curPhysDims[0] = specW;
                curPhysDims[1] = specH;

                int[] dimsOut = new int[2];
                String[] codecNameOut = new String[1];
                MediaCodec enc = null;
                Surface encSurface = null;
                ShellDisplayControl.MirrorHandle mirror = null;
                boolean attachedVirtualSurface = false;

                try {
                    enc = createEncoderWithFallback(specW, specH, reqMaxEdge, reqFps, activeBitrate, dimsOut, codecNameOut);
                    int encW = dimsOut[0];
                    int encH = dimsOut[1];
                    encSurface = enc.createInputSurface();
                    synchronized (codecLock) {
                        enc.start();
                        activeCodecRef.set(enc);
                    }
                    if (isVirtual) {
                        if (!vdHost.attachVirtualDisplaySurface(targetDisplayId, encSurface, encW, encH)) {
                            throw new IllegalStateException("virtual_display_attach_failed:" + targetDisplayId);
                        }
                        attachedVirtualSurface = true;
                        vdHost.pokeVirtualDisplay(targetDisplayId);
                    } else {
                        mirror = ShellDisplayControl.createMirrorDisplay("AstmoraH264", encW, encH, encSurface);
                    }

                    JSONObject meta = new JSONObject();
                    meta.put("codec", "h264");
                    meta.put("displayId", targetDisplayId);
                    meta.put("width", encW);
                    meta.put("height", encH);
                    meta.put("screenWidth", specW);
                    meta.put("screenHeight", specH);
                    meta.put("fps", reqFps);
                    meta.put("bitrateBps", activeBitrate);
                    meta.put("backend", (isVirtual ? "shell-virtual+" : "shell-mirror+")
                            + (codecNameOut[0] != null ? codecNameOut[0] : "avc"));
                    writeRecord(outLock, out, FRAME_TYPE_META, meta.toString().getBytes(StandardCharsets.UTF_8));
                    Log.i(TAG, "started H.264 stream (d" + targetDisplayId + "): " + encW + "x" + encH
                            + " (src " + specW + "x" + specH + ") @" + reqFps + "fps "
                            + (activeBitrate / 1000) + "kbps codec=" + codecNameOut[0]);

                    byte[] cachedCsd = null;
                    boolean sentAnyFrame = false;
                    boolean pokedInitial = false;
                    boolean pokedSecond = false;
                    long startedMs = System.currentTimeMillis();
                    long lastFrameAtMs = startedMs;
                    long lastVirtualCheckMs = startedMs;
                    long lastVirtualTouchMs = startedMs;
                    MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();

                    while (!stop.get()) {
                        long nowMs = System.currentTimeMillis();
                        if (isVirtual) {
                            if (nowMs - lastVirtualTouchMs >= 5_000L) {
                                lastVirtualTouchMs = nowMs;
                                vdHost.touchVirtualDisplay(targetDisplayId);
                            }
                            if (displayChanged.getAndSet(false) || (nowMs - lastVirtualCheckMs) >= 500L) {
                                lastVirtualCheckMs = nowMs;
                                int[] nextSpec = vdHost.queryVirtualDisplaySpec(targetDisplayId);
                                if (nextSpec == null || nextSpec.length < 4) {
                                    Log.i(TAG, "virtual display closed while streaming: d" + targetDisplayId);
                                    stop.set(true);
                                    break;
                                }
                                if (nextSpec[0] != specW || nextSpec[1] != specH || nextSpec[3] != specGen) {
                                    Log.i(TAG, "virtual display geometry changed (d" + targetDisplayId + "): "
                                            + specW + "x" + specH + " -> " + nextSpec[0] + "x" + nextSpec[1]);
                                    break;
                                }
                            }
                        } else if (displayChanged.getAndSet(false)) {
                            ShellDisplayControl.DisplaySpec nextSpec = ShellDisplayControl.queryDisplaySpec();
                            if (nextSpec.width != specW || nextSpec.height != specH) {
                                Log.i(TAG, "display orientation changed: " + specW + "x" + specH
                                        + " -> " + nextSpec.width + "x" + nextSpec.height);
                                break;
                            }
                        }

                        Integer nextBps = pendingBitrate.getAndSet(null);
                        if (nextBps != null && nextBps != activeBitrate) {
                            activeBitrate = nextBps;
                            try {
                                Bundle bp = new Bundle();
                                bp.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, activeBitrate);
                                enc.setParameters(bp);
                            } catch (Throwable ignored) {
                            }
                        }

                        if (keyframeRequested.get()) {
                            long nowKf = System.currentTimeMillis();
                            boolean fireNow = false;
                            synchronized (codecLock) {
                                if (nowKf - lastKeyframeAtMs[0] >= KEYFRAME_COOLDOWN_MS) {
                                    lastKeyframeAtMs[0] = nowKf;
                                    fireNow = true;
                                }
                            }
                            if (fireNow && keyframeRequested.compareAndSet(true, false)) {
                                try {
                                    Bundle kp = new Bundle();
                                    kp.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
                                    enc.setParameters(kp);
                                } catch (Throwable ignored) {
                                }
                            }
                        }

                        // Adaptive poll timeout: MediaCodec returns immediately when an encoded frame
                        // is ready, so extending the timeout on static/screen-off intervals adds zero
                        // frame latency while cutting idle wakeups from 250Hz down to 4-10Hz.
                        long idleSinceFrameMs = Math.max(0L, nowMs - lastFrameAtMs);
                        long dequeueTimeoutUs;
                        if (!sentAnyFrame || idleSinceFrameMs < 500L) {
                            dequeueTimeoutUs = 16_000L;
                        } else if (idleSinceFrameMs < 3_000L) {
                            dequeueTimeoutUs = 50_000L;
                        } else if (!isVirtual && !ShellDisplayControl.isInteractive()) {
                            dequeueTimeoutUs = 250_000L;
                        } else {
                            dequeueTimeoutUs = 100_000L;
                        }
                        int outIdx = enc.dequeueOutputBuffer(info, dequeueTimeoutUs);
                        if (outIdx == MediaCodec.INFO_TRY_AGAIN_LATER) {
                            long elapsed = System.currentTimeMillis() - startedMs;
                            if (!sentAnyFrame && !pokedInitial && elapsed >= 100L) {
                                pokedInitial = true;
                                if (isVirtual) {
                                    vdHost.pokeVirtualDisplay(targetDisplayId);
                                } else if (mirror != null) {
                                    mirror.pokeInitialFrame(encW, encH, specDpi);
                                }
                            } else if (isVirtual && !sentAnyFrame && !pokedSecond && elapsed >= 380L) {
                                pokedSecond = true;
                                vdHost.pokeVirtualDisplay(targetDisplayId);
                            }
                            continue;
                        }
                        while (outIdx >= 0 && !stop.get()) {
                            try {
                                if (info.size > 0) {
                                    ByteBuffer buf = enc.getOutputBuffer(outIdx);
                                    if (buf != null) {
                                        buf.position(info.offset);
                                        buf.limit(info.offset + info.size);
                                        byte[] raw = new byte[info.size];
                                        buf.get(raw);

                                        boolean isCsd = (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0;
                                        boolean isIdr = (info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0;

                                        if (isCsd) {
                                            cachedCsd = raw;
                                        } else {
                                            byte[] annexB;
                                            if (isIdr && cachedCsd != null && !containsSpsNal(raw)) {
                                                annexB = new byte[cachedCsd.length + raw.length];
                                                System.arraycopy(cachedCsd, 0, annexB, 0, cachedCsd.length);
                                                System.arraycopy(raw, 0, annexB, cachedCsd.length, raw.length);
                                            } else {
                                                annexB = raw;
                                            }
                                            byte[] pkt = buildWsH264Packet(isIdr, encW, encH, info.presentationTimeUs, annexB);
                                            writeRecord(outLock, out, FRAME_TYPE_H264, pkt);
                                            sentAnyFrame = true;
                                            lastFrameAtMs = System.currentTimeMillis();
                                        }
                                    }
                                }
                            } finally {
                                enc.releaseOutputBuffer(outIdx, false);
                            }
                            outIdx = enc.dequeueOutputBuffer(info, 0L);
                        }
                    }
                } finally {
                    synchronized (codecLock) {
                        activeCodecRef.set(null);
                    }
                    if (attachedVirtualSurface && vdHost != null && encSurface != null) {
                        try {
                            vdHost.detachVirtualDisplaySurface(targetDisplayId, encSurface);
                        } catch (Throwable ignored) {
                        }
                    }
                    if (mirror != null) {
                        try {
                            mirror.release();
                        } catch (Throwable ignored) {
                        }
                    }
                    if (enc != null) {
                        try {
                            enc.stop();
                        } catch (Throwable ignored) {
                        }
                        try {
                            enc.release();
                        } catch (Throwable ignored) {
                        }
                    }
                    if (encSurface != null) {
                        try {
                            encSurface.release();
                        } catch (Throwable ignored) {
                        }
                    }
                }
            }
        } catch (Throwable t) {
            if (!stop.get()) {
                String msg = t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
                Log.w(TAG, "H.264 stream (d" + targetDisplayId + ") ended with error: " + msg);
                try {
                    writeRecord(outLock, out, FRAME_TYPE_ERROR, msg.getBytes(StandardCharsets.UTF_8));
                } catch (Throwable ignored) {
                }
            }
        } finally {
            stop.set(true);
            synchronized (inputWake) {
                inputWake.notifyAll();
            }
            disableAudio.run();
            ACTIVE_SESSIONS.remove(targetDisplayId, stop);
            ShellDisplayControl.unregisterDisplayListener(displayListener);
            dispThread.quitSafely();
            Log.i(TAG, "H.264 stream stopped (d" + targetDisplayId + ")");
        }
    }

    private static byte[] buildWsH264Packet(boolean keyframe, int w, int h, long ptsUs, byte[] annexB) {
        byte[] pkt = new byte[H264_HEADER_BYTES + annexB.length];
        pkt[0] = WS_BIN_H264_MAGIC;
        pkt[1] = keyframe ? VIDEO_FLAG_KEYFRAME : 0;
        pkt[2] = (byte) ((w >>> 8) & 0xFF);
        pkt[3] = (byte) (w & 0xFF);
        pkt[4] = (byte) ((h >>> 8) & 0xFF);
        pkt[5] = (byte) (h & 0xFF);
        long pts = Math.max(0L, ptsUs);
        for (int i = 0; i < 8; i++) {
            pkt[6 + i] = (byte) ((pts >>> ((7 - i) * 8)) & 0xFF);
        }
        System.arraycopy(annexB, 0, pkt, H264_HEADER_BYTES, annexB.length);
        return pkt;
    }

    private static byte[] buildWsAudioPacket(
            int sampleRate, int channels, long ptsUs, byte[] pcm, int len) {
        byte[] pkt = new byte[AUDIO_HEADER_BYTES + len];
        pkt[0] = WS_BIN_AUDIO_MAGIC;
        pkt[1] = AUDIO_CODEC_PCM16LE;
        pkt[2] = (byte) Math.max(1, Math.min(2, channels));
        pkt[3] = 0;
        pkt[4] = (byte) ((sampleRate >>> 24) & 0xFF);
        pkt[5] = (byte) ((sampleRate >>> 16) & 0xFF);
        pkt[6] = (byte) ((sampleRate >>> 8) & 0xFF);
        pkt[7] = (byte) (sampleRate & 0xFF);
        long pts = Math.max(0L, ptsUs);
        for (int i = 0; i < 8; i++) {
            pkt[8 + i] = (byte) ((pts >>> ((7 - i) * 8)) & 0xFF);
        }
        System.arraycopy(pcm, 0, pkt, AUDIO_HEADER_BYTES, len);
        return pkt;
    }

    private static void writeRecord(Object lock, DataOutputStream out, byte type, byte[] payload) throws IOException {
        synchronized (lock) {
            out.writeByte(type);
            out.writeInt(payload.length);
            out.write(payload);
            out.flush();
        }
    }

    private static boolean containsSpsNal(byte[] data) {
        int len = data.length;
        for (int i = 0; i + 4 < len; i++) {
            int sc = 0;
            if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) {
                sc = 3;
            } else if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1) {
                sc = 4;
            }
            if (sc > 0 && (i + sc) < len) {
                int nalType = data[i + sc] & 0x1F;
                if (nalType == 7) {
                    return true;
                }
                i += sc;
            }
        }
        return false;
    }

    private static MediaCodec createEncoderWithFallback(
            int physW,
            int physH,
            int maxEdge,
            int fps,
            int bitrate,
            int[] outDims,
            String[] outCodecName) throws IOException {
        int[] edges = new int[] {
            Math.min(maxEdge, 3200),
            Math.min(maxEdge, 2400),
            Math.min(maxEdge, 1920),
            1280,
        };
        IOException lastErr = null;
        for (int edge : edges) {
            int[] dims = computeAlignedDims(physW, physH, edge);
            try {
                MediaCodec codec = createHardwareAvcEncoder(dims[0], dims[1], fps, bitrate, outCodecName);
                outDims[0] = dims[0];
                outDims[1] = dims[1];
                return codec;
            } catch (IOException e) {
                lastErr = e;
            } catch (Throwable t) {
                lastErr = new IOException(t);
            }
        }
        throw lastErr != null ? lastErr : new IOException("无法初始化硬件 H.264 编码器");
    }

    private static MediaCodec createHardwareAvcEncoder(
            int w,
            int h,
            int fps,
            int bitrate,
            String[] outCodecName) throws IOException {
        String hwName = findHardwareEncoderName(MediaFormat.MIMETYPE_VIDEO_AVC);
        if (hwName == null) {
            MediaCodec fallback = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC);
            outCodecName[0] = fallback.getName();
            fallback.configure(buildEncoderFormat(w, h, fps, bitrate, -1, -1, false), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            return fallback;
        }
        outCodecName[0] = hwName;
        int[] profileLevel = findBestAvcProfileLevel(hwName, w, h, fps);
        if (profileLevel != null) {
            MediaCodec high = MediaCodec.createByCodecName(hwName);
            try {
                high.configure(
                        buildEncoderFormat(w, h, fps, bitrate, profileLevel[0], profileLevel[1], true),
                        null,
                        null,
                        MediaCodec.CONFIGURE_FLAG_ENCODE);
                return high;
            } catch (Throwable ignored) {
                high.release();
            }
        }
        MediaCodec base = MediaCodec.createByCodecName(hwName);
        try {
            base.configure(buildEncoderFormat(w, h, fps, bitrate, -1, -1, true), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            return base;
        } catch (Throwable firstErr) {
            base.release();
            MediaCodec retry = MediaCodec.createByCodecName(hwName);
            retry.configure(buildEncoderFormat(w, h, fps, bitrate, -1, -1, false), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            return retry;
        }
    }

    private static MediaFormat buildEncoderFormat(
            int w,
            int h,
            int fps,
            int bitrate,
            int profile,
            int level,
            boolean withOptionalTuning) {
        MediaFormat fmt = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h);
        fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, bitrate);
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, fps);
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 4);
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709);
        fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED);
        fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO);
        if (profile > 0 && level > 0) {
            fmt.setInteger(MediaFormat.KEY_PROFILE, profile);
            fmt.setInteger(MediaFormat.KEY_LEVEL, level);
        }
        if (withOptionalTuning) {
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR);
            fmt.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0);
            fmt.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 500_000L);
            fmt.setInteger(MediaFormat.KEY_PRIORITY, 0);
            fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, Math.max(fps * 2, 120));
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && fps < 120) {
                // Leave ~8% headroom above target fps so 120Hz/144Hz LTPO displays with slight
                // vsync jitter (e.g. 16.4ms) aren't rejected by GraphicBufferSource down to ~45fps.
                fmt.setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, fps * 1.08f);
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                fmt.setInteger(MediaFormat.KEY_LATENCY, 1);
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
            }
        }
        return fmt;
    }

    private static String findHardwareEncoderName(String mime) {
        MediaCodecList list = new MediaCodecList(MediaCodecList.REGULAR_CODECS);
        for (MediaCodecInfo info : list.getCodecInfos()) {
            if (!info.isEncoder()) continue;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isSoftwareOnly()) continue;
            String lower = info.getName().toLowerCase();
            if (lower.startsWith("omx.google.") || lower.startsWith("c2.android.")) continue;
            for (String type : info.getSupportedTypes()) {
                if (type.equalsIgnoreCase(mime)) {
                    return info.getName();
                }
            }
        }
        return null;
    }

    private static int chooseDesiredAvcLevel(int w, int h, int fps) {
        int maxEdge = Math.max(w, h);
        long mbPerSec = ((long) ((w + 15) / 16)) * ((long) ((h + 15) / 16)) * Math.max(fps, 30);
        if (maxEdge > 2400 || mbPerSec > 983_040L) {
            return MediaCodecInfo.CodecProfileLevel.AVCLevel52;
        }
        if (maxEdge > 2160 || mbPerSec > 522_240L) {
            return MediaCodecInfo.CodecProfileLevel.AVCLevel51;
        }
        return MediaCodecInfo.CodecProfileLevel.AVCLevel42;
    }

    private static int[] findBestAvcProfileLevel(String codecName, int w, int h, int fps) {
        try {
            int desiredLevel = chooseDesiredAvcLevel(w, h, fps);
            MediaCodecList list = new MediaCodecList(MediaCodecList.REGULAR_CODECS);
            for (MediaCodecInfo info : list.getCodecInfos()) {
                if (!info.isEncoder() || !codecName.equals(info.getName())) continue;
                MediaCodecInfo.CodecCapabilities caps = info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC);
                if (caps == null || caps.profileLevels == null) return null;
                int bestHigh = -1;
                int bestMain = -1;
                for (MediaCodecInfo.CodecProfileLevel pl : caps.profileLevels) {
                    if (pl.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileHigh && pl.level > bestHigh) {
                        bestHigh = pl.level;
                    } else if (pl.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileMain && pl.level > bestMain) {
                        bestMain = pl.level;
                    }
                }
                if (bestHigh > 0) {
                    return new int[] {
                        MediaCodecInfo.CodecProfileLevel.AVCProfileHigh,
                        Math.min(bestHigh, desiredLevel),
                    };
                }
                if (bestMain > 0) {
                    return new int[] {
                        MediaCodecInfo.CodecProfileLevel.AVCProfileMain,
                        Math.min(bestMain, desiredLevel),
                    };
                }
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private static int[] computeAlignedDims(int srcW, int srcH, int maxEdge) {
        int safeW = Math.max(320, srcW);
        int safeH = Math.max(320, srcH);
        float scale = Math.min(1.0f, maxEdge / (float) Math.max(safeW, safeH));
        // Round to nearest 16px (instead of flooring) to halve aspect-ratio error on phone displays.
        int w = Math.max(320, ((Math.round(safeW * scale) + 8) / 16) * 16);
        int h = Math.max(320, ((Math.round(safeH * scale) + 8) / 16) * 16);
        return new int[] { w, h };
    }

    private static int clamp(int v, int lo, int hi) {
        return Math.max(lo, Math.min(hi, v));
    }
}
