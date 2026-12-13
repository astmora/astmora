package ai.astmora.control;

import android.annotation.SuppressLint;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioRecord;
import android.os.Build;
import android.os.HandlerThread;
import android.os.Looper;
import android.util.Log;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;

/**
 * 虚拟屏单应用精准静音器（运行在 UID 2000 ShellHostMain 进程内，依赖 MODIFY_AUDIO_ROUTING）：
 * - 通过 Android 标准 AudioPolicy + AudioMixingRule(RULE_MATCH_UID) + AudioMix(ROUTE_FLAG_LOOP_BACK)
 *   仅将虚拟屏中运行的目标 App 音频定向到静默回环消费槽（不输出到扬声器/蓝牙），
 *   主屏音乐/视频/通话音频 100% 不受影响；
 * - 后台轻线程持续丢弃回环 PCM 缓冲，确保抖音/B站等视频播放器流畅渲染不阻塞；
 * - 虚拟屏关闭、切回主屏或 ShellHost 进程退出时立即注销策略，绝不残留静音状态。
 */
@SuppressLint("PrivateApi,BlockedPrivateApi,SoonBlockedPrivateApi,DiscouragedPrivateApi,MissingPermission")
final class ShellVirtualAudioMuter {
    private static final String TAG = "AstmoraControlShell";
    private static final int SAMPLE_RATE = 48_000;
    static final int STREAM_SAMPLE_RATE = 24_000;
    static final int STREAM_CHANNELS = 2;
    private static final int FALLBACK_RULE_MATCH_UID = 0x4;
    private static final int FALLBACK_RULE_MATCH_ATTRIBUTE_USAGE = 0x1;
    private static final int FALLBACK_ROUTE_FLAG_RENDER = 0x1;
    private static final int FALLBACK_ROUTE_FLAG_LOOP_BACK = 0x2;

    interface AudioFrameConsumer {
        void onPcmChunk(byte[] pcm16le, int len, int sampleRate, int channels, long ptsUs);
    }

    private static final Object LOCK = new Object();
    private static final Object MAIN_CAPTURE_LOCK = new Object();
    private static final ConcurrentHashMap<String, Integer> MUTED_PKG_UIDS = new ConcurrentHashMap<>();
    private static final CopyOnWriteArrayList<AudioFrameConsumer> VIRTUAL_CONSUMERS = new CopyOnWriteArrayList<>();
    private static final CopyOnWriteArrayList<AudioFrameConsumer> MAIN_CONSUMERS = new CopyOnWriteArrayList<>();

    private static HandlerThread policyThread;
    private static AudioManager cachedAudioManager;
    private static Object activePolicy;
    private static AudioRecord activeSink;
    private static Thread drainThread;
    private static volatile boolean drainRunning = false;
    private static volatile String lastBackendStatus = "idle";

    private static Object mainCapturePolicy;
    private static AudioRecord mainCaptureSink;
    private static Thread mainCaptureThread;
    private static volatile boolean mainCaptureRunning = false;

    private ShellVirtualAudioMuter() {}

    static void addVirtualAudioConsumer(AudioFrameConsumer consumer) {
        if (consumer != null) {
            VIRTUAL_CONSUMERS.addIfAbsent(consumer);
        }
    }

    static void removeVirtualAudioConsumer(AudioFrameConsumer consumer) {
        if (consumer != null) {
            VIRTUAL_CONSUMERS.remove(consumer);
        }
    }

    static boolean startMainAudioCapture(Context ctx, AudioFrameConsumer consumer) {
        if (consumer == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return false;
        }
        synchronized (MAIN_CAPTURE_LOCK) {
            MAIN_CONSUMERS.addIfAbsent(consumer);
            if (mainCaptureRunning && mainCaptureSink != null) {
                return true;
            }
            return setupMainCapturePolicyLocked(ctx);
        }
    }

    static void stopMainAudioCapture(AudioFrameConsumer consumer) {
        if (consumer == null) {
            return;
        }
        synchronized (MAIN_CAPTURE_LOCK) {
            MAIN_CONSUMERS.remove(consumer);
            if (MAIN_CONSUMERS.isEmpty()) {
                teardownMainCaptureLocked();
            }
        }
    }

    static boolean mutePackage(Context ctx, String pkg) {
        if (ctx == null || pkg == null || pkg.trim().isEmpty()) {
            return false;
        }
        String cleanPkg = pkg.trim();
        int uid = resolvePackageUid(ctx, cleanPkg);
        if (uid <= 0) {
            Log.w(TAG, "无法解析目标包 UID，跳过静音: " + cleanPkg);
            lastBackendStatus = "uid_unresolved:" + cleanPkg;
            return false;
        }
        synchronized (LOCK) {
            Integer prev = MUTED_PKG_UIDS.put(cleanPkg, uid);
            if (prev != null && prev == uid && activePolicy != null) {
                return true;
            }
            return rebuildPolicyLocked(ctx);
        }
    }

    static void unmutePackage(String pkg) {
        if (pkg == null || pkg.trim().isEmpty()) {
            return;
        }
        synchronized (LOCK) {
            if (MUTED_PKG_UIDS.remove(pkg.trim()) == null) {
                return;
            }
            if (MUTED_PKG_UIDS.isEmpty()) {
                teardownPolicyLocked();
                lastBackendStatus = "idle";
            } else {
                rebuildPolicyLocked(null);
            }
        }
    }

    static void unmuteAll() {
        synchronized (LOCK) {
            MUTED_PKG_UIDS.clear();
            teardownPolicyLocked();
            lastBackendStatus = "idle";
        }
    }

    static boolean isMuted(String pkg) {
        return pkg != null && MUTED_PKG_UIDS.containsKey(pkg.trim());
    }

    static boolean isPolicyActive() {
        return activePolicy != null;
    }

    static String statusSummary() {
        return lastBackendStatus;
    }

    private static boolean rebuildPolicyLocked(Context ctx) {
        teardownPolicyLocked();
        if (MUTED_PKG_UIDS.isEmpty()) {
            lastBackendStatus = "idle";
            return true;
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            lastBackendStatus = "unsupported_sdk";
            return false;
        }

        Context effectiveCtx = ctx != null ? ctx : ShellWorkarounds.getFakeContext();
        AudioManager am = cachedAudioManager;
        if (am == null && effectiveCtx != null) {
            am = (AudioManager) effectiveCtx.getSystemService(Context.AUDIO_SERVICE);
            cachedAudioManager = am;
        }
        if (am == null) {
            lastBackendStatus = "no_audio_manager";
            return false;
        }

        Set<Integer> uids = new LinkedHashSet<>(MUTED_PKG_UIDS.values());
        try {
            Class<?> ruleClass = Class.forName("android.media.audiopolicy.AudioMixingRule");
            Class<?> ruleBuilderClass = Class.forName("android.media.audiopolicy.AudioMixingRule$Builder");
            Class<?> mixClass = Class.forName("android.media.audiopolicy.AudioMix");
            Class<?> mixBuilderClass = Class.forName("android.media.audiopolicy.AudioMix$Builder");
            Class<?> policyClass = Class.forName("android.media.audiopolicy.AudioPolicy");
            Class<?> policyBuilderClass = Class.forName("android.media.audiopolicy.AudioPolicy$Builder");

            int ruleMatchUid = readStaticInt(ruleClass, "RULE_MATCH_UID", FALLBACK_RULE_MATCH_UID);
            int routeLoopBack = readStaticInt(mixClass, "ROUTE_FLAG_LOOP_BACK", FALLBACK_ROUTE_FLAG_LOOP_BACK);

            Object ruleBuilder = ruleBuilderClass.getDeclaredConstructor().newInstance();
            Method addMixRule = ruleBuilderClass.getMethod("addMixRule", int.class, Object.class);
            for (Integer uid : uids) {
                addMixRule.invoke(ruleBuilder, ruleMatchUid, uid);
            }
            // Allow muting even when an app sets ALLOW_CAPTURE_BY_NONE or uses media/game/unknown usage.
            try {
                Method setTargetMixRole = ruleBuilderClass.getMethod("setTargetMixRole", int.class);
                int mixRolePlayers = readStaticInt(ruleClass, "MIX_ROLE_PLAYERS", 0);
                setTargetMixRole.invoke(ruleBuilder, mixRolePlayers);
            } catch (Throwable ignored) {
            }
            Object rule = ruleBuilderClass.getMethod("build").invoke(ruleBuilder);

            AudioFormat format = new AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(SAMPLE_RATE)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                    .build();

            Constructor<?> mixBuilderCtor = mixBuilderClass.getConstructor(ruleClass);
            Object mixBuilder = mixBuilderCtor.newInstance(rule);
            mixBuilderClass.getMethod("setFormat", AudioFormat.class).invoke(mixBuilder, format);
            mixBuilderClass.getMethod("setRouteFlags", int.class).invoke(mixBuilder, routeLoopBack);
            Object mix = mixBuilderClass.getMethod("build").invoke(mixBuilder);

            Constructor<?> policyBuilderCtor = policyBuilderClass.getConstructor(Context.class);
            Object policyBuilder = policyBuilderCtor.newInstance(effectiveCtx);
            policyBuilderClass.getMethod("addMix", mixClass).invoke(policyBuilder, mix);
            policyBuilderClass.getMethod("setLooper", Looper.class).invoke(policyBuilder, ensurePolicyLooperLocked());
            Object policy = policyBuilderClass.getMethod("build").invoke(policyBuilder);

            Method regMethod = AudioManager.class.getMethod("registerAudioPolicy", policyClass);
            Object regResObj = regMethod.invoke(am, policy);
            int regRes = regResObj instanceof Integer ? (Integer) regResObj : -1;
            if (regRes != 0) {
                Log.w(TAG, "registerAudioPolicy failed rc=" + regRes + " uids=" + uids);
                lastBackendStatus = "register_failed:" + regRes;
                return false;
            }

            AudioRecord sink = null;
            try {
                Method createSink = policyClass.getMethod("createAudioRecordSink", mixClass);
                Object sinkObj = createSink.invoke(policy, mix);
                if (sinkObj instanceof AudioRecord) {
                    sink = (AudioRecord) sinkObj;
                    sink.startRecording();
                }
            } catch (Throwable t) {
                Log.w(TAG, "createAudioRecordSink warning: " + t.getMessage());
            }

            activePolicy = policy;
            activeSink = sink;
            if (sink != null) {
                final AudioRecord sinkRef = sink;
                drainRunning = true;
                drainThread = new Thread(() -> drainSilentSink(sinkRef), "astmora-vd-mute-drain");
                drainThread.setDaemon(true);
                drainThread.start();
            }

            lastBackendStatus = "audio_policy_loopback:" + uids;
            Log.i(TAG, "虚拟屏应用已精准静音 (AudioPolicy loopback, uids=" + uids + ", pkgs=" + MUTED_PKG_UIDS.keySet() + ")");
            return true;
        } catch (Throwable t) {
            Throwable cause = t.getCause() != null ? t.getCause() : t;
            String msg = cause.getClass().getSimpleName() + ": " + cause.getMessage();
            Log.w(TAG, "AudioPolicy 虚拟屏静音注册失败: " + msg);
            lastBackendStatus = "error:" + msg;
            return false;
        }
    }

    private static void drainSilentSink(AudioRecord sink) {
        // 48kHz stereo 16-bit PCM: 3840 bytes = 20ms chunk -> downsampled 2:1 to 1920 bytes (24kHz stereo).
        byte[] raw = new byte[3840];
        byte[] down = new byte[1920];
        try {
            while (drainRunning && activeSink == sink) {
                int n = sink.read(raw, 0, raw.length, AudioRecord.READ_BLOCKING);
                if (n < 0) {
                    break;
                }
                if (n >= 8 && !VIRTUAL_CONSUMERS.isEmpty()) {
                    int outLen = downsample48To24Stereo(raw, n, down);
                    if (outLen > 0) {
                        long ptsUs = System.nanoTime() / 1000L;
                        for (AudioFrameConsumer c : VIRTUAL_CONSUMERS) {
                            try {
                                c.onPcmChunk(down, outLen, STREAM_SAMPLE_RATE, STREAM_CHANNELS, ptsUs);
                            } catch (Throwable ignored) {
                            }
                        }
                    }
                }
            }
        } catch (Throwable ignored) {
        }
    }

    private static boolean setupMainCapturePolicyLocked(Context ctx) {
        teardownMainCaptureLocked();
        Context effectiveCtx = ctx != null ? ctx : ShellWorkarounds.getFakeContext();
        AudioManager am = cachedAudioManager;
        if (am == null && effectiveCtx != null) {
            am = (AudioManager) effectiveCtx.getSystemService(Context.AUDIO_SERVICE);
            cachedAudioManager = am;
        }
        if (am == null) {
            return false;
        }
        try {
            Class<?> ruleClass = Class.forName("android.media.audiopolicy.AudioMixingRule");
            Class<?> ruleBuilderClass = Class.forName("android.media.audiopolicy.AudioMixingRule$Builder");
            Class<?> mixClass = Class.forName("android.media.audiopolicy.AudioMix");
            Class<?> mixBuilderClass = Class.forName("android.media.audiopolicy.AudioMix$Builder");
            Class<?> policyClass = Class.forName("android.media.audiopolicy.AudioPolicy");
            Class<?> policyBuilderClass = Class.forName("android.media.audiopolicy.AudioPolicy$Builder");

            int ruleMatchUsage = readStaticInt(
                    ruleClass, "RULE_MATCH_ATTRIBUTE_USAGE", FALLBACK_RULE_MATCH_ATTRIBUTE_USAGE);
            int routeRender = readStaticInt(mixClass, "ROUTE_FLAG_RENDER", FALLBACK_ROUTE_FLAG_RENDER);
            int routeLoopBack = readStaticInt(mixClass, "ROUTE_FLAG_LOOP_BACK", FALLBACK_ROUTE_FLAG_LOOP_BACK);

            int[] routeAttempts = new int[] { routeLoopBack | routeRender, routeLoopBack };
            Method regMethod = AudioManager.class.getMethod("registerAudioPolicy", policyClass);
            for (int routeFlags : routeAttempts) {
                Object ruleBuilder = ruleBuilderClass.getDeclaredConstructor().newInstance();
                Method addRule = ruleBuilderClass.getMethod("addRule", AudioAttributes.class, int.class);
                int[] usages = new int[] {
                    AudioAttributes.USAGE_MEDIA,
                    AudioAttributes.USAGE_GAME,
                    AudioAttributes.USAGE_UNKNOWN,
                };
                for (int usage : usages) {
                    AudioAttributes attrs = new AudioAttributes.Builder().setUsage(usage).build();
                    addRule.invoke(ruleBuilder, attrs, ruleMatchUsage);
                }
                Object rule = ruleBuilderClass.getMethod("build").invoke(ruleBuilder);

                AudioFormat format = new AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(SAMPLE_RATE)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                        .build();

                Object mixBuilder = mixBuilderClass.getConstructor(ruleClass).newInstance(rule);
                mixBuilderClass.getMethod("setFormat", AudioFormat.class).invoke(mixBuilder, format);
                mixBuilderClass.getMethod("setRouteFlags", int.class).invoke(mixBuilder, routeFlags);
                Object mix = mixBuilderClass.getMethod("build").invoke(mixBuilder);

                Object policyBuilder = policyBuilderClass.getConstructor(Context.class).newInstance(effectiveCtx);
                policyBuilderClass.getMethod("addMix", mixClass).invoke(policyBuilder, mix);
                policyBuilderClass.getMethod("setLooper", Looper.class)
                        .invoke(policyBuilder, ensurePolicyLooperLocked());
                Object policy = policyBuilderClass.getMethod("build").invoke(policyBuilder);

                Object regResObj = regMethod.invoke(am, policy);
                int regRes = regResObj instanceof Integer ? (Integer) regResObj : -1;
                if (regRes != 0) {
                    continue;
                }
                Method createSink = policyClass.getMethod("createAudioRecordSink", mixClass);
                Object sinkObj = createSink.invoke(policy, mix);
                if (!(sinkObj instanceof AudioRecord)) {
                    unregisterPolicyQuietly(am, policy);
                    continue;
                }
                AudioRecord sink = (AudioRecord) sinkObj;
                sink.startRecording();
                mainCapturePolicy = policy;
                mainCaptureSink = sink;
                mainCaptureRunning = true;
                final AudioRecord sinkRef = sink;
                mainCaptureThread = new Thread(() -> pumpMainCaptureSink(sinkRef), "astmora-main-audio-cap");
                mainCaptureThread.setDaemon(true);
                mainCaptureThread.start();
                Log.i(TAG, "主屏远控音频环回采集已启动 (routeFlags=" + routeFlags + ")");
                return true;
            }
        } catch (Throwable t) {
            Log.w(TAG, "主屏远控音频采集启动失败: " + t.getMessage());
        }
        return false;
    }

    private static void pumpMainCaptureSink(AudioRecord sink) {
        byte[] raw = new byte[3840];
        byte[] down = new byte[1920];
        try {
            while (mainCaptureRunning && mainCaptureSink == sink) {
                int n = sink.read(raw, 0, raw.length, AudioRecord.READ_BLOCKING);
                if (n < 0) {
                    break;
                }
                if (n >= 8 && !MAIN_CONSUMERS.isEmpty()) {
                    int outLen = downsample48To24Stereo(raw, n, down);
                    if (outLen > 0) {
                        long ptsUs = System.nanoTime() / 1000L;
                        for (AudioFrameConsumer c : MAIN_CONSUMERS) {
                            try {
                                c.onPcmChunk(down, outLen, STREAM_SAMPLE_RATE, STREAM_CHANNELS, ptsUs);
                            } catch (Throwable ignored) {
                            }
                        }
                    }
                }
            }
        } catch (Throwable ignored) {
        }
    }

    private static void teardownMainCaptureLocked() {
        mainCaptureRunning = false;
        AudioRecord sink = mainCaptureSink;
        mainCaptureSink = null;
        if (sink != null) {
            try {
                sink.stop();
            } catch (Throwable ignored) {
            }
            try {
                sink.release();
            } catch (Throwable ignored) {
            }
        }
        Thread t = mainCaptureThread;
        mainCaptureThread = null;
        if (t != null && t != Thread.currentThread()) {
            try {
                t.interrupt();
                t.join(250L);
            } catch (Throwable ignored) {
            }
        }
        Object policy = mainCapturePolicy;
        mainCapturePolicy = null;
        if (policy != null && cachedAudioManager != null) {
            unregisterPolicyQuietly(cachedAudioManager, policy);
        }
    }

    private static void unregisterPolicyQuietly(AudioManager am, Object policy) {
        try {
            Class<?> policyClass = Class.forName("android.media.audiopolicy.AudioPolicy");
            try {
                Method unregAsync = AudioManager.class.getMethod("unregisterAudioPolicyAsync", policyClass);
                unregAsync.invoke(am, policy);
            } catch (NoSuchMethodException e) {
                Method unreg = AudioManager.class.getMethod("unregisterAudioPolicy", policyClass);
                unreg.invoke(am, policy);
            }
        } catch (Throwable ignored) {
        }
    }

    /** 2:1 box-filter downsample from 48kHz stereo PCM16LE to 24kHz stereo PCM16LE. */
    private static int downsample48To24Stereo(byte[] src, int srcLen, byte[] dst) {
        int pairs = srcLen / 8; // 2 stereo frames = 8 bytes
        int maxPairs = dst.length / 4;
        if (pairs > maxPairs) {
            pairs = maxPairs;
        }
        int si = 0;
        int di = 0;
        for (int i = 0; i < pairs; i++) {
            int l0 = (src[si] & 0xFF) | (src[si + 1] << 8);
            int r0 = (src[si + 2] & 0xFF) | (src[si + 3] << 8);
            int l1 = (src[si + 4] & 0xFF) | (src[si + 5] << 8);
            int r1 = (src[si + 6] & 0xFF) | (src[si + 7] << 8);
            int l = (l0 + l1) >> 1;
            int r = (r0 + r1) >> 1;
            dst[di] = (byte) (l & 0xFF);
            dst[di + 1] = (byte) ((l >>> 8) & 0xFF);
            dst[di + 2] = (byte) (r & 0xFF);
            dst[di + 3] = (byte) ((r >>> 8) & 0xFF);
            si += 8;
            di += 4;
        }
        return di;
    }

    private static void teardownPolicyLocked() {
        drainRunning = false;
        AudioRecord sink = activeSink;
        activeSink = null;
        if (sink != null) {
            try {
                sink.stop();
            } catch (Throwable ignored) {
            }
            try {
                sink.release();
            } catch (Throwable ignored) {
            }
        }
        Thread dt = drainThread;
        drainThread = null;
        if (dt != null && dt != Thread.currentThread()) {
            try {
                dt.interrupt();
                dt.join(250L);
            } catch (Throwable ignored) {
            }
        }
        Object policy = activePolicy;
        activePolicy = null;
        if (policy != null && cachedAudioManager != null) {
            try {
                Class<?> policyClass = Class.forName("android.media.audiopolicy.AudioPolicy");
                try {
                    Method unregAsync = AudioManager.class.getMethod("unregisterAudioPolicyAsync", policyClass);
                    unregAsync.invoke(cachedAudioManager, policy);
                } catch (NoSuchMethodException e) {
                    Method unreg = AudioManager.class.getMethod("unregisterAudioPolicy", policyClass);
                    unreg.invoke(cachedAudioManager, policy);
                }
            } catch (Throwable t) {
                Log.w(TAG, "unregisterAudioPolicy ignored: " + t.getMessage());
            }
        }
    }

    private static Looper ensurePolicyLooperLocked() {
        if (policyThread == null || !policyThread.isAlive()) {
            policyThread = new HandlerThread("astmora-audio-mute-policy");
            policyThread.setDaemon(true);
            policyThread.start();
        }
        return policyThread.getLooper();
    }

    private static int readStaticInt(Class<?> cls, String fieldName, int fallback) {
        try {
            Field f = cls.getDeclaredField(fieldName);
            f.setAccessible(true);
            return f.getInt(null);
        } catch (Throwable ignored) {
            return fallback;
        }
    }

    private static int resolvePackageUid(Context ctx, String pkg) {
        try {
            PackageManager pm = ctx.getPackageManager();
            if (pm != null) {
                ApplicationInfo ai = pm.getApplicationInfo(pkg, 0);
                if (ai != null && ai.uid > 0) {
                    return ai.uid;
                }
            }
        } catch (Throwable ignored) {
        }
        Process p = null;
        try {
            p = new ProcessBuilder("pm", "list", "packages", "-U", pkg).start();
            try (BufferedReader br = new BufferedReader(
                    new InputStreamReader(p.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                String prefix = "package:" + pkg + " ";
                while ((line = br.readLine()) != null) {
                    if (line.startsWith(prefix)) {
                        int idx = line.indexOf("uid:");
                        if (idx >= 0) {
                            String raw = line.substring(idx + 4).trim().split("[,\\s]+")[0];
                            return Integer.parseInt(raw);
                        }
                    }
                }
            }
            p.waitFor();
        } catch (Throwable ignored) {
        } finally {
            if (p != null) {
                p.destroy();
            }
        }
        return -1;
    }

    // Keep unused import check happy across SDK stubs
    static {
        AudioAttributes.class.getName();
        List.class.getName();
        ArrayList.class.getName();
    }
}
