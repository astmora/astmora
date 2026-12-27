package ai.astmora.workbench;

import android.app.ActivityOptions;
import android.app.PendingIntent;
import android.app.RemoteInput;
import android.app.Service;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Point;
import android.graphics.RadialGradient;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.provider.Settings;
import android.text.TextUtils;
import android.util.DisplayMetrics;
import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.animation.ValueAnimator;
import android.view.Gravity;
import android.view.VelocityTracker;
import android.view.animation.DecelerateInterpolator;
import android.view.animation.OvershootInterpolator;
import android.view.animation.PathInterpolator;
import android.view.HapticFeedbackConstants;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.GridView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.text.BreakIterator;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Astmora 智能悬浮球（双层半弧应用与 AI 圈、FV 联动指针、灵动通知胶囊、全能手势导航与框选识屏）
 */
public class AstmoraOverlayService extends Service {
    private static AstmoraOverlayService instance;
    private static final String PREFS = "astmora_device_overlay";

    private WindowManager windows;
    private FloatingOrbView ball;
    private OverlayRadialArcView arcMenuView;
    private CapsuleHostLayout capsuleHost;
    private LinearLayout capsule;
    private boolean capsuleClosing;
    private boolean capsuleAnchoredToBall;
    private boolean capsuleFromLeft;
    private OverlayNotification activeCapsuleItem;
    private OverlayNotification unreadNotification;
    private ValueAnimator unreadDotAnimator;
    private float unreadPulse;
    private ArrowPointerView pointerView;
    private RegionPickerView regionPicker;
    private View selectionFrame;
    private TextView selectionLabel;
    private LinearLayout actionPill;
    private LinearLayout wordBurst;
    private View agentClickRing;
    private View agentClickHalo;
    private View imeWatcher;
    private OverlayPinnedImageManager pinnedImageManager;
    private OverlayQuickAskController quickAskController;
    private OverlayChoiceController choiceController;
    private OverlaySelectionSheet selectionSheet;
    private OverlayTranslationController translationController;
    private OverlayContextAssistant contextAssistant;
    private boolean agentThinking;
    private JSONObject selectedTarget;
    private boolean agentCursorActive;
    private boolean agentCursorHidBall;
    private boolean agentCursorDismissing;
    private ValueAnimator agentPointerGlide;
    private ValueAnimator ballImeAnimator;
    private int watcherImeTop;
    private int a11yImeTop;
    private int currentImeTop;
    private int agentGlideGeneration;
    private int agentVisualX;
    private int agentVisualY;
    private final ExecutorService sidebarExecutor = Executors.newSingleThreadExecutor();
    private static volatile List<SidebarAppItem> cachedSidebarApps;
    private static final java.util.concurrent.ConcurrentHashMap<String, Drawable> compactIconCache =
        new java.util.concurrent.ConcurrentHashMap<>();
    private volatile boolean loadingSidebarApps;
    private static final long AGENT_CURSOR_HOLD_MS = 2400L;
    private static final long AGENT_CURSOR_CLICK_HOLD_MS = 3000L;

    private WindowManager.LayoutParams ballParams;
    private WindowManager.LayoutParams arcMenuParams;
    private WindowManager.LayoutParams capsuleParams;
    private WindowManager.LayoutParams pointerParams;
    private WindowManager.LayoutParams regionPickerParams;
    private WindowManager.LayoutParams selectionFrameParams;
    private WindowManager.LayoutParams selectionLabelParams;
    private WindowManager.LayoutParams actionPillParams;
    private WindowManager.LayoutParams wordBurstParams;
    private WindowManager.LayoutParams agentClickRingParams;
    private WindowManager.LayoutParams agentClickHaloParams;
    private WindowManager.LayoutParams imeWatcherParams;

    private int ballSize;
    private int pointerSize;
    /** View-pixel hotspot: FV cross center. Matches ArrowPointerView and scale pivots. */
    private int arrowTipInset;
    private int screenWidth;
    private int screenHeight;
    private int ballX;
    private int ballY;
    private int pointerX;
    private int pointerY;
    private boolean isEdgeTucked;
    private boolean ballMoveModeActive;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable exitBallMoveModeTimeout = () -> exitBallMoveMode(false);
    private final Runnable ballIdleFade = () -> {
        if (ball == null || actionPill != null || arcMenuView != null || ballMoveModeActive) return;
        float targetAlpha;
        if (isEdgeTucked) {
            targetAlpha = OverlayPreferences.isCoreRobotEnabled(this) ? 0.56f : 0.24f;
        } else if (OverlayContextAssistant.isFullscreenLandscapeGuardActive(this)) {
            targetAlpha = 0.30f;
        } else if (OverlayPreferences.isCoreRobotEnabled(this)) {
            targetAlpha = (unreadNotification != null || agentThinking) ? 1.0f : 0.90f;
        } else {
            targetAlpha = (unreadNotification != null || agentThinking) ? 0.72f : 0.38f;
        }
        ball.animate().alpha(targetAlpha).setDuration(420).setInterpolator(new DecelerateInterpolator()).start();
    };
    private final Runnable hideCapsuleRunnable = this::retractCapsuleToAnchor;
    /** Drag pause turns the FV cross from red to yellow. */
    private final Runnable settlePointerColor = () -> {
        if (pointerView != null) pointerView.setAiming(false);
    };
    /** Finger dwell while the cross is out; then the cross freezes and a drag becomes a crop. */
    private static final long BOX_HOLD_MS = 800L;
    private int dragRegionWidth;
    private int dragRegionHeight;

    public static boolean canDraw(Context context) {
        return Settings.canDrawOverlays(context);
    }

    public static boolean running() {
        return instance != null;
    }

    public static AstmoraOverlayService current() {
        return instance;
    }

    public static boolean start(Context context) {
        if (!canDraw(context)) return false;
        context.getSharedPreferences(PREFS, MODE_PRIVATE).edit()
            .putBoolean("overlay_enabled", true)
            .apply();
        if (instance != null) return true;
        try {
            context.startService(new Intent(context, AstmoraOverlayService.class));
            return true;
        } catch (Exception error) {
            return false;
        }
    }

    public static boolean stop(Context context) {
        try {
            context.stopService(new Intent(context, AstmoraOverlayService.class));
            return true;
        } catch (Exception error) {
            return false;
        }
    }

    public static boolean stopFromUser(Context context) {
        context.getSharedPreferences(PREFS, MODE_PRIVATE).edit()
            .putBoolean("overlay_enabled", false)
            .apply();
        return stop(context);
    }

    public static void restoreIfEnabled(Context context) {
        if (!canDraw(context)) return;
        boolean enabled = context.getSharedPreferences(PREFS, MODE_PRIVATE)
            .getBoolean("overlay_enabled", true);
        if (enabled) start(context);
    }

    public static void onThemeChanged() {
        AstmoraOverlayService service = instance;
        if (service == null) return;
        service.main.post(() -> {
            if (service.ball != null) service.ball.invalidate();
            if (service.arcMenuView != null) {
                service.arcMenuView.invalidate();
            }
        });
    }

    public static void showChoiceOverlay(Context context, org.json.JSONObject choiceJson) {
        if (context != null) restoreIfEnabled(context);
        AstmoraOverlayService service = instance;
        if (service == null || service.choiceController == null) return;
        service.choiceController.show(choiceJson);
    }

    public static void dismissChoiceOverlay(String choiceId) {
        AstmoraOverlayService service = instance;
        if (service == null || service.choiceController == null) return;
        service.choiceController.dismissIfMatching(choiceId);
    }

    public static void showNotification(String title, String message) {
        AstmoraOverlayService service = instance;
        if (service == null) return;
        OverlayNotification item = new OverlayNotification(
            "astmora:manual",
            service.getPackageName(),
            "Astmora",
            title,
            message,
            null,
            null,
            "",
            "",
            true
        );
        service.main.post(() -> service.displayNotificationCapsule(item));
    }

    public static void showAgentNotification(
        Context context,
        String title,
        String message,
        String agent,
        String session
    ) {
        if (context != null) restoreIfEnabled(context);
        AstmoraOverlayService service = instance;
        if (service == null) return;
        String safeAgent = agent == null ? "" : agent.trim();
        String safeSession = session == null ? "" : session.trim();
        OverlayNotification item = new OverlayNotification(
            "astmora:" + safeAgent + ":" + safeSession,
            service.getPackageName(),
            "Astmora",
            title,
            message,
            null,
            null,
            safeAgent,
            safeSession,
            true
        );
        service.main.post(() -> service.displayNotificationCapsule(item));
    }

    public static void showExternalNotification(
        String sourceKey,
        String packageName,
        String appName,
        String title,
        String message,
        Drawable icon,
        PendingIntent contentIntent
    ) {
        showExternalNotification(sourceKey, packageName, appName, title, message, icon, contentIntent, null, null);
    }

    public static void showExternalNotification(
        String sourceKey,
        String packageName,
        String appName,
        String title,
        String message,
        Drawable icon,
        PendingIntent contentIntent,
        PendingIntent replyActionIntent,
        RemoteInput replyRemoteInput
    ) {
        // 悬浮球不接管系统通知栏的第三方应用通知，仅保留 Astmora 自身消息。
    }

    public static void setAgentThinking(boolean thinking) {
        AstmoraOverlayService service = instance;
        if (service == null) return;
        service.main.post(() -> {
            service.agentThinking = thinking;
            if (service.ball != null) {
                service.ball.setThinking(thinking);
            }
            if (thinking) {
                service.cancelBallIdleFade();
            } else {
                service.scheduleBallIdleFade();
            }
        });
    }

    public static void onDesktopClipboardReceived(Context context, String text) {
        if (context == null || TextUtils.isEmpty(text)) return;
        String trimmed = text.trim();
        OverlayStashStore.addText(context, trimmed, OverlayStashStore.SOURCE_DESKTOP);
        AstmoraOverlayService service = instance;
        if (service == null) return;
        if (service.contextAssistant != null) {
            service.contextAssistant.suppressNextClipboard(trimmed);
        }
        OverlayNotification item = new OverlayNotification(
            "astmora:desktop-clip:" + System.currentTimeMillis(),
            service.getPackageName(),
            "跨端中转",
            "💻 来自电脑",
            trimmed,
            null,
            null,
            null,
            null,
            OverlayPreferences.quickAskAgent(service),
            OverlayPreferences.quickAskSession(service),
            true
        );
        service.main.post(() -> service.displayNotificationCapsule(item));
    }

    public static void openQuickAskOverlay(Context context, boolean withScreen) {
        if (context != null) restoreIfEnabled(context);
        AstmoraOverlayService service = instance;
        if (service == null) return;
        service.main.post(() -> service.openQuickAsk("✦ Astmora 轻聊", "", null, withScreen, false, false));
    }

    public static void openHubOverlay(Context context, boolean startVoice) {
        if (context == null) return;
        AstmoraOverlayService service = instance;
        if (service != null) {
            service.main.post(() -> {
                service.cancelBallIdleFade();
                service.hideRadialArcImmediate();
                if (service.quickAskController != null && service.quickAskController.isShowing()) {
                    service.quickAskController.dismiss();
                }
            });
        }
        try {
            Intent intent = new Intent(context.getApplicationContext(), ai.astmora.workbench.launcher.AstmoraHubOverlayActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            intent.putExtra("auto_voice", startVoice);
            context.getApplicationContext().startActivity(intent);
        } catch (Exception ignored) {}
    }

    public static void onCoreStyleChanged() {
        AstmoraOverlayService service = instance;
        if (service == null) return;
        service.main.post(() -> {
            boolean coreEnabled = OverlayPreferences.isCoreRobotEnabled(service);
            service.ballSize = coreEnabled ? service.dp(64) : service.dp(46);
            if (service.ball != null && service.ballParams != null) {
                service.ball.refreshCoreStyle();
                service.ball.setContentDescription(coreEnabled ? "Astmora 智能中枢" : "Astmora 悬浮核心");
                service.ballParams.width = service.ballSize;
                service.ballParams.height = service.ballSize;
                service.ballParams.x = service.ballX - service.ballSize / 2;
                service.ballParams.y = service.effectiveBallScreenY() - service.statusBarTop() - service.ballSize / 2;
                try {
                    service.windows.updateViewLayout(service.ball, service.ballParams);
                } catch (Exception ignored) {}
                service.dockBallAfterDrag();
            }
        });
    }

    public static void onExternalNotificationRemoved(String sourceKey) {
        AstmoraOverlayService service = instance;
        if (service == null || TextUtils.isEmpty(sourceKey)) return;
        service.main.post(() -> {
            if (service.unreadNotification != null
                && sourceKey.equals(service.unreadNotification.sourceKey)) {
                service.clearUnreadNotification();
            }
        });
    }

    public static void clearInternalUnreadNotifications() {
        AstmoraOverlayService service = instance;
        if (service == null) return;
        service.main.post(() -> {
            if (service.unreadNotification != null && service.unreadNotification.internal) {
                service.clearUnreadNotification();
            }
        });
    }

    @Override
    public void onCreate() {
        super.onCreate();
        instance = this;
        windows = (WindowManager) getSystemService(WINDOW_SERVICE);
        DisplayMetrics metrics = getResources().getDisplayMetrics();
        screenWidth = Math.max(1, metrics.widthPixels);
        screenHeight = Math.max(1, metrics.heightPixels);
        AstmoraRobotProfileStore.ensureLoaded(this);
        AstmoraRobotProfileStore.refreshFromServer(this);
        ballSize = OverlayPreferences.isCoreRobotEnabled(this) ? dp(64) : dp(46);
        pointerSize = dp(44);
        arrowTipInset = pointerSize / 2;

        ballX = getSharedPreferences(PREFS, MODE_PRIVATE)
            .getInt("ball_x", screenWidth - ballSize / 2 - dp(8));
        ballY = getSharedPreferences(PREFS, MODE_PRIVATE)
            .getInt("ball_y", screenHeight / 2);
        ballX = clamp(ballX, ballSize / 2, screenWidth - ballSize / 2);
        ballY = clamp(ballY, ballSize / 2, screenHeight - ballSize / 2);

        pointerX = ballX - dp(48);
        pointerY = ballY - dp(48);
        isEdgeTucked = false;
        getSharedPreferences(PREFS, MODE_PRIVATE).edit().putBoolean("ball_enabled", true).apply();

        createBall();
        createImeWatcher();
        initCopilotControllers();
        preloadSidebarAppsAsync();
    }

    private void initCopilotControllers() {
        pinnedImageManager = new OverlayPinnedImageManager(
            this,
            windows,
            new OverlayPinnedImageManager.PinCallbacks() {
                @Override
                public void onAskAi(Bitmap bitmap) {
                    openQuickAsk("✦ 贴图问 AI", "请帮我解读这张截图的重点内容", bitmap, false, false, false);
                }

                @Override
                public void onOcrBitmap(Bitmap bitmap, int centerX, int centerY) {
                    if (bitmap == null || bitmap.isRecycled()) return;
                    Toast.makeText(AstmoraOverlayService.this, "正在提取贴图文字…", Toast.LENGTH_SHORT).show();
                    AstmoraAccessibilityService.recognizeBitmap(bitmap, new AstmoraAccessibilityService.Completion() {
                        @Override
                        public void accept(JSONObject result) {
                            String recognized = result == null ? "" : result.optString("text", "").trim();
                            if (recognized.isEmpty()) {
                                Toast.makeText(AstmoraOverlayService.this, "贴图中未识别到文字", Toast.LENGTH_SHORT).show();
                                return;
                            }
                            showWordBurst(recognized, centerX, centerY);
                        }

                        @Override
                        public void reject(String code) {
                            Toast.makeText(AstmoraOverlayService.this, "贴图识字失败: " + code, Toast.LENGTH_SHORT).show();
                        }
                    });
                }

                @Override
                public void onTranslateBitmap(Bitmap bitmap) {
                    if (translationController != null) {
                        translationController.translateBitmap(bitmap);
                    }
                }

                @Override
                public void onRelayDesktop(Bitmap bitmap) {
                    relayBitmapToDesktop(bitmap, "悬浮贴图");
                }
            }
        );
        selectionSheet = new OverlaySelectionSheet(
            this,
            windows,
            new OverlaySelectionSheet.HostCallbacks() {
                @Override
                public void onOpenFullTranslator(String text) {
                    openTranslateQuickAsk(text);
                }

                @Override
                public void onAskAiWithPrompt(String title, String prompt) {
                    openQuickAsk(title, prompt, null, false, true, false);
                }

                @Override
                public void onDismissed() {
                    scheduleIdleFadeForAnchor();
                }
            }
        );
        translationController = new OverlayTranslationController(
            this,
            windows,
            new OverlayTranslationController.HostCallbacks() {
                @Override
                public void prepareForScreenCapture(Runnable readyAction) {
                    hideRadialArcImmediate();
                    hideActionPill();
                    hideWordBurst();
                    hideCapsuleImmediate();
                    hideElementPicker();
                    if (ball != null) ball.setVisibility(View.INVISIBLE);
                    main.postDelayed(() -> {
                        if (readyAction != null) readyAction.run();
                    }, 80L);
                }

                @Override
                public void restoreAfterScreenCapture() {
                    if (ball != null && !agentCursorActive && arcMenuView == null) {
                        ball.setVisibility(View.VISIBLE);
                    }
                }

                @Override
                public void onOpenSelectionSheet(String text) {
                    showWordBurst(text, screenWidth / 2, screenHeight / 2);
                }

                @Override
                public void onAskAiFollowUp(String title, String prompt) {
                    openQuickAsk(title, prompt, null, false, true, false);
                }

                @Override
                public void onDismissed() {
                    if (ball != null && !agentCursorActive && arcMenuView == null) {
                        ball.setVisibility(View.VISIBLE);
                    }
                    scheduleIdleFadeForAnchor();
                }
            }
        );
        quickAskController = new OverlayQuickAskController(
            this,
            windows,
            new OverlayQuickAskController.HostCallbacks() {
                @Override
                public void openWorkbench(String agentId, String session) {
                    openAgentWorkbench(agentId, session);
                }

                @Override
                public void openVoiceCall(String agentId, String session) {
                    openAgentVoiceCall(agentId, session);
                }

                @Override
                public void openNotificationOriginal(OverlayNotification item) {
                    openNotificationTarget(item);
                }

                @Override
                public void onOpenSelectionSheet(String text) {
                    showWordBurst(text, screenWidth / 2, screenHeight / 2);
                }

                @Override
                public void onDismissed() {
                    scheduleIdleFadeForAnchor();
                }
            }
        );
        choiceController = new OverlayChoiceController(this, windows);
        contextAssistant = new OverlayContextAssistant(
            this,
            windows,
            new OverlayContextAssistant.ActionListener() {
                @Override
                public void onAskAiPrompt(String title, String prompt) {
                    openQuickAsk(title, prompt, null, false, true, false);
                }

                @Override
                public void onTranslateText(String text) {
                    openTranslateQuickAsk(text);
                }

                @Override
                public void onAnchorPulse() {
                    if (ball != null) {
                        ball.triggerNotificationPulse();
                    }
                }

                @Override
                public int anchorScreenX() {
                    return ballX;
                }

                @Override
                public int anchorScreenY() {
                    return effectiveBallScreenY();
                }

                @Override
                public boolean anchorOnLeft() {
                    return ballX < screenWidth / 2;
                }
            }
        );
        contextAssistant.start();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        DisplayMetrics metrics = getResources().getDisplayMetrics();
        screenWidth = Math.max(1, metrics.widthPixels);
        screenHeight = Math.max(1, metrics.heightPixels);
        hideRadialArcImmediate();
        if (OverlayContextAssistant.isFullscreenLandscapeGuardActive(this)) {
            scheduleBallIdleFade();
        }
        dockBallAfterDrag();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        super.onDestroy();
        main.removeCallbacksAndMessages(null);
        if (ballImeAnimator != null) {
            ballImeAnimator.cancel();
            ballImeAnimator = null;
        }
        if (unreadDotAnimator != null) {
            unreadDotAnimator.cancel();
            unreadDotAnimator = null;
        }
        hideCapsuleImmediate();
        hideRegionPicker();
        hideElementPicker();
        hideActionPill();
        hidePointer();
        hideAgentClickRing();
        hideRadialArcImmediate();
        hideWordBurst();
        if (pinnedImageManager != null) pinnedImageManager.dismissAll();
        if (choiceController != null) choiceController.destroy();
        if (quickAskController != null) quickAskController.dismiss();
        if (translationController != null) translationController.dismiss();
        if (contextAssistant != null) contextAssistant.stop();
        removeView(ball);
        removeView(imeWatcher);
        sidebarExecutor.shutdownNow();
        ball = null;
        imeWatcher = null;
        imeWatcherParams = null;
        instance = null;
    }

    // ==========================================
    // 悬浮球形态与双层半弧应用圈（无冗余侧边条）
    // ==========================================

    private void createBall() {
        ball = new FloatingOrbView(this);
        ball.setContentDescription(OverlayPreferences.isCoreRobotEnabled(this) ? "Astmora 智能中枢" : "Astmora 悬浮核心");

        ballParams = overlayParams(
            ballSize,
            ballX - ballSize / 2,
            effectiveBallScreenY() - statusBarTop() - ballSize / 2
        );
        attachBallGestures(ball);
        addView(ball, ballParams);
        scheduleBallIdleFade();
    }

    private void createImeWatcher() {
        if (imeWatcher != null) return;
        imeWatcher = new View(this);
        imeWatcher.setAlpha(0f);
        imeWatcherParams = new WindowManager.LayoutParams(
            1,
            WindowManager.LayoutParams.MATCH_PARENT,
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
                : WindowManager.LayoutParams.TYPE_PHONE,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                | WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM
                | WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
                | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT
        );
        imeWatcherParams.gravity = Gravity.TOP | Gravity.START;
        imeWatcherParams.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            imeWatcher.setOnApplyWindowInsetsListener((v, insets) -> {
                boolean imeVisible = insets.isVisible(WindowInsets.Type.ime());
                int imeBottom = insets.getInsets(WindowInsets.Type.ime()).bottom;
                int top = (imeVisible && imeBottom > dp(80)) ? (screenHeight - imeBottom) : 0;
                updateWatcherImeTop(top);
                return insets;
            });
        } else {
            imeWatcher.addOnLayoutChangeListener((v, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
                int[] loc = new int[2];
                v.getLocationOnScreen(loc);
                int visibleBottom = loc[1] + (bottom - top);
                int shrunk = screenHeight - visibleBottom;
                int detectedTop = (shrunk > dp(100) && visibleBottom > dp(120)) ? visibleBottom : 0;
                updateWatcherImeTop(detectedTop);
            });
        }
        addView(imeWatcher, imeWatcherParams);
        imeWatcher.post(() -> {
            if (imeWatcher != null) imeWatcher.requestApplyInsets();
        });
    }

    public static void notifyAccessibilityImeTop(int imeTop) {
        AstmoraOverlayService service = instance;
        if (service == null) return;
        service.main.post(() -> service.updateA11yImeTop(imeTop));
    }

    private void updateWatcherImeTop(int top) {
        watcherImeTop = Math.max(0, top);
        recomputeImeAvoidance();
    }

    private void updateA11yImeTop(int top) {
        a11yImeTop = Math.max(0, top);
        recomputeImeAvoidance();
    }

    private void recomputeImeAvoidance() {
        int nextTop;
        if (watcherImeTop > 0 && a11yImeTop > 0) {
            nextTop = Math.min(watcherImeTop, a11yImeTop);
        } else {
            nextTop = Math.max(watcherImeTop, a11yImeTop);
        }
        if (nextTop == 0 && currentImeTop == 0) return;
        if (nextTop > 0 && Math.abs(nextTop - currentImeTop) < dp(4)) return;
        currentImeTop = nextTop;
        animateBallToEffectiveY();
        if (quickAskController != null) {
            quickAskController.onImeTopChanged(currentImeTop);
        }
    }

    private int effectiveBallScreenY() {
        int minY = ballSize / 2;
        int maxY = Math.max(minY, screenHeight - ballSize / 2);
        int base = clamp(ballY, minY, maxY);
        if (currentImeTop <= 0) return base;
        int minCenter = statusBarTop() + ballSize / 2 + dp(8);
        int safeMax = Math.max(minCenter, currentImeTop - ballSize / 2 - dp(12));
        return Math.min(base, safeMax);
    }

    private void animateBallToEffectiveY() {
        if (ball == null || ballParams == null || agentCursorActive || ball.getTag() != null) {
            return;
        }
        int targetParamsY = effectiveBallScreenY() - statusBarTop() - ballSize / 2;
        if (ballImeAnimator != null) {
            ballImeAnimator.cancel();
            ballImeAnimator = null;
        }
        if (Math.abs(ballParams.y - targetParamsY) <= dp(2)) {
            ballParams.y = targetParamsY;
            updateView(ball, ballParams);
            syncAnchoredCapsuleWithBall();
            return;
        }
        ValueAnimator animator = ValueAnimator.ofInt(ballParams.y, targetParamsY);
        animator.setDuration(200L);
        animator.setInterpolator(new DecelerateInterpolator(1.6f));
        animator.addUpdateListener(anim -> {
            if (ball == null || ballParams == null || ball.getTag() != null) return;
            ballParams.y = (Integer) anim.getAnimatedValue();
            updateView(ball, ballParams);
            syncAnchoredCapsuleWithBall();
        });
        animator.addListener(new AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(Animator animation) {
                if (ballImeAnimator == animation) ballImeAnimator = null;
            }
        });
        ballImeAnimator = animator;
        animator.start();
    }

    private void toggleEdgeTuck() {
        if (isEdgeTucked) {
            untuckBallFromEdge();
        } else {
            tuckBallToEdge(true);
        }
    }

    private void tuckBallToEdge(boolean showToast) {
        hideRadialArcImmediate();
        hideActionPill();
        hideElementPicker();
        hidePointer();
        isEdgeTucked = true;
        boolean toLeft = ballX < screenWidth / 2;
        ballX = toLeft ? ballSize / 2 : (screenWidth - ballSize / 2);
        saveBallPosition();
        dockBallAfterDrag();
        scheduleBallIdleFade();
        if (showToast) {
            Toast.makeText(this, "悬浮球已贴边半隐，单击最近任务 / 双击展开半弧圈", Toast.LENGTH_SHORT).show();
        }
    }

    private void untuckBallFromEdge() {
        if (!isEdgeTucked) return;
        isEdgeTucked = false;
        int inset = ballSize / 2 + dp(8);
        int maxX = Math.max(inset, screenWidth - inset);
        ballX = ballX <= screenWidth / 2 ? inset : maxX;
        dockBallAfterDrag();
        saveBallPosition();
        cancelBallIdleFade();
        scheduleBallIdleFade();
    }

    private List<OverlayRadialArcView.ArcAppEntry> buildRankedArcApps() {
        List<SidebarAppItem> raw = cachedSidebarApps;
        if (raw == null || raw.isEmpty()) return new ArrayList<>();
        List<String> pinnedOrder = OverlayPreferences.pinnedPackages(this);
        Set<String> pinnedSet = new HashSet<>(pinnedOrder);
        List<String> recentOrder = OverlayPreferences.recentPackages(this);
        List<OverlayRadialArcView.ArcAppEntry> converted = new ArrayList<>(raw.size());
        for (SidebarAppItem item : raw) {
            converted.add(new OverlayRadialArcView.ArcAppEntry(
                item.packageName,
                item.label,
                item.icon,
                item.launch,
                pinnedSet.contains(item.packageName)
            ));
        }
        List<OverlayRadialArcView.ArcAppEntry> ranked =
            OverlayRadialArcView.rankEntries(this, converted, pinnedSet, pinnedOrder, recentOrder);
        // 仅对实际进入半弧候选的前 12 个应用按需解码并缩放到 48dp 紧凑位图，避免一次性常驻全机数百个高清图标占用 140MB 显存/内存
        int limit = Math.min(12, ranked.size());
        List<OverlayRadialArcView.ArcAppEntry> hydrated = new ArrayList<>(limit);
        for (int i = 0; i < limit; i++) {
            OverlayRadialArcView.ArcAppEntry e = ranked.get(i);
            Drawable icon = e.icon != null ? e.icon : loadCompactIconForPackage(e.packageName, e.launchIntent);
            hydrated.add(new OverlayRadialArcView.ArcAppEntry(
                e.packageName,
                e.label,
                icon,
                e.launchIntent,
                e.pinned
            ));
        }
        return hydrated;
    }

    private Drawable loadCompactIconForPackage(String packageName, Intent launchIntent) {
        if (TextUtils.isEmpty(packageName)) return null;
        Drawable cached = compactIconCache.get(packageName);
        if (cached != null) return cached;
        try {
            PackageManager pm = getPackageManager();
            Drawable rawIcon = launchIntent != null
                ? pm.getActivityIcon(launchIntent)
                : pm.getApplicationIcon(packageName);
            if (rawIcon == null) return null;
            int targetPx = Math.max(48, dp(48));
            Bitmap bmp = Bitmap.createBitmap(targetPx, targetPx, Bitmap.Config.ARGB_8888);
            Canvas c = new Canvas(bmp);
            rawIcon.setBounds(0, 0, targetPx, targetPx);
            rawIcon.draw(c);
            android.graphics.drawable.BitmapDrawable compact =
                new android.graphics.drawable.BitmapDrawable(getResources(), bmp);
            if (compactIconCache.size() > 28) {
                compactIconCache.clear();
            }
            compactIconCache.put(packageName, compact);
            return compact;
        } catch (Throwable ignored) {
            return null;
        }
    }

    private String resolveArcQuickPillLabel() {
        if (unreadNotification != null) {
            String t = !TextUtils.isEmpty(unreadNotification.title)
                ? unreadNotification.title
                : unreadNotification.appName;
            if (t.length() > 10) t = t.substring(0, 10) + "…";
            return "🔔 未读 · " + t;
        }
        int stashCount = OverlayStashStore.count(this);
        if (stashCount > 0) {
            return "📥 中转站 · " + stashCount + " 条";
        }
        return "";
    }

    private void showRadialArcMenu(boolean oneStrokeMode) {
        exitBallMoveMode(false);
        if (arcMenuView != null) {
            hideRadialArcImmediate();
        }
        hideActionPill();
        hideWordBurst();
        hideCapsuleImmediate();
        hideElementPicker();
        hideRegionPicker();
        if (contextAssistant != null) contextAssistant.hideHint();
        if (isEdgeTucked) {
            untuckBallFromEdge();
        }
        cancelBallIdleFade();
        if (cachedSidebarApps == null && !loadingSidebarApps) {
            preloadSidebarAppsAsync();
        }

        int anchorX = ballX;
        int anchorY = effectiveBallScreenY();
        int statusTop = statusBarTop();
        int viewH = Math.max(1, screenHeight - statusTop);

        arcMenuView = new OverlayRadialArcView(
            this,
            anchorX,
            anchorY,
            screenWidth,
            screenHeight,
            statusTop,
            oneStrokeMode,
            resolveArcQuickPillLabel(),
            buildRankedArcApps(),
            new OverlayRadialArcView.Listener() {
                @Override
                public void onLaunchApp(OverlayRadialArcView.ArcAppEntry entry) {
                    if (entry != null && !TextUtils.isEmpty(entry.packageName)) {
                        OverlayPreferences.recordRecentPackage(AstmoraOverlayService.this, entry.packageName);
                    }
                    hideRadialArcImmediate();
                    scheduleBallIdleFade();
                    if (entry != null) {
                        launchAppInMiniWindow(entry.launchIntent, entry.packageName);
                    }
                }

                @Override
                public boolean onTogglePinApp(OverlayRadialArcView.ArcAppEntry entry) {
                    if (entry == null || TextUtils.isEmpty(entry.packageName)) return false;
                    boolean pinned = OverlayPreferences.togglePinnedPackage(
                        AstmoraOverlayService.this,
                        entry.packageName
                    );
                    Toast.makeText(
                        AstmoraOverlayService.this,
                        pinned ? ("★ 已置顶到半弧首屏：" + entry.label) : ("已取消置顶：" + entry.label),
                        Toast.LENGTH_SHORT
                    ).show();
                    if (arcMenuView != null) {
                        arcMenuView.setApps(buildRankedArcApps());
                    }
                    return pinned;
                }

                @Override
                public void onTriggerCopilot(String actionId) {
                    if (OverlayRadialArcView.COPILOT_MOVE_BALL.equals(actionId)) {
                        enterBallMoveMode();
                        return;
                    }
                    hideRadialArcImmediate();
                    scheduleBallIdleFade();
                    if (OverlayRadialArcView.COPILOT_QUICK_ASK.equals(actionId)) {
                        openQuickAsk("✦ Astmora 轻聊", "", null, false, false, false);
                    } else if (OverlayRadialArcView.COPILOT_SCREEN_INSPECT.equals(actionId)) {
                        openScreenInspectFromSidebar();
                    } else if (OverlayRadialArcView.COPILOT_REGION_CROP.equals(actionId)) {
                        openSidebarRegionOcr();
                    } else if (OverlayRadialArcView.COPILOT_TRANSLATE.equals(actionId)) {
                        openFullScreenTranslateFromSidebar();
                    }
                }

                @Override
                public void onOneStrokePromoteToBallDrag(float rawX, float rawY) {
                    promoteArcOneStrokeToBallDrag(rawX, rawY);
                }

                @Override
                public void onTapCenterHub() {
                    hideRadialArcImmediate();
                    scheduleBallIdleFade();
                    if (unreadNotification != null) {
                        OverlayNotification target = unreadNotification;
                        clearUnreadNotification();
                        openNotificationTarget(target);
                    } else {
                        launchWorkbench();
                    }
                }

                @Override
                public void onTapQuickPill() {
                    hideRadialArcImmediate();
                    scheduleBallIdleFade();
                    if (unreadNotification != null) {
                        OverlayNotification target = unreadNotification;
                        clearUnreadNotification();
                        openNotificationTarget(target);
                        return;
                    }
                    List<OverlayStashStore.StashItem> items = OverlayStashStore.list(AstmoraOverlayService.this);
                    if (!items.isEmpty()) {
                        OverlayStashStore.StashItem latest = items.get(0);
                        if (latest.isImage()) {
                            Bitmap bmp = OverlayStashStore.loadBitmap(latest);
                            if (bmp != null && pinnedImageManager != null) {
                                pinnedImageManager.pinBitmap(bmp, dp(24), screenHeight / 4, screenWidth, screenHeight);
                                bmp.recycle();
                            }
                        } else {
                            ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                            if (cm != null) {
                                cm.setPrimaryClip(ClipData.newPlainText("astmora", latest.text));
                                Toast.makeText(AstmoraOverlayService.this, "已复制最近中转内容", Toast.LENGTH_SHORT).show();
                            }
                        }
                    }
                }

                @Override
                public void onCenterDragMove(float rawX, float rawY) {
                    if (ball == null || ballParams == null) return;
                    isEdgeTucked = false;
                    ball.setVisibility(View.VISIBLE);
                    ball.setAlpha(0.95f);
                    ball.setOrbState(FloatingOrbView.STATE_MOVING);
                    ballX = clamp(Math.round(rawX), ballSize / 2, screenWidth - ballSize / 2);
                    ballY = clamp(Math.round(rawY), ballSize / 2, screenHeight - ballSize / 2);
                    ballParams.x = ballX - ballSize / 2;
                    ballParams.y = ballY - statusBarTop() - ballSize / 2;
                    updateView(ball, ballParams);
                    ball.setEdgeSnapPreview(ballFlushAgainstSide());
                }

                @Override
                public void onCenterDragEnd(float rawX, float rawY) {
                    if (ball != null) {
                        ball.setEdgeSnapPreview(false);
                        ball.setOrbState(FloatingOrbView.STATE_IDLE);
                    }
                    if (ballFlushAgainstSide()) {
                        tuckBallToEdge(true);
                    } else {
                        isEdgeTucked = false;
                        dockBallAfterDrag();
                        saveBallPosition();
                        scheduleBallIdleFade();
                    }
                }

                @Override
                public void onRequestDismiss() {
                    hideRadialArcImmediate();
                    scheduleBallIdleFade();
                }
            }
        );

        arcMenuParams = overlayParams(screenWidth, viewH, 0, 0);
        arcMenuParams.flags |= WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH;
        addView(arcMenuView, arcMenuParams);
        if (ball != null) {
            ball.setAlpha(0f);
        }
    }

    private void hideRadialArcImmediate() {
        if (arcMenuView != null) {
            arcMenuView.animate().cancel();
            removeView(arcMenuView);
            arcMenuView = null;
            arcMenuParams = null;
        }
        if (ball != null && !agentCursorActive) {
            ball.setVisibility(View.VISIBLE);
            ball.setAlpha(1f);
        }
    }

    private void enterBallMoveMode() {
        hideRadialArcImmediate();
        ballMoveModeActive = true;
        cancelBallIdleFade();
        main.removeCallbacks(exitBallMoveModeTimeout);
        main.postDelayed(exitBallMoveModeTimeout, 15_000L);
        if (ball != null) {
            ball.setVisibility(View.VISIBLE);
            ball.setAlpha(0.98f);
            ball.setOrbState(FloatingOrbView.STATE_MOVING);
            ball.triggerNotificationPulse();
        }
        Toast.makeText(this, "✥ 已开启移球：拖动悬浮球到新位置（轻点固定）", Toast.LENGTH_SHORT).show();
    }

    private void exitBallMoveMode(boolean restoreIdleVisual) {
        main.removeCallbacks(exitBallMoveModeTimeout);
        if (!ballMoveModeActive) return;
        ballMoveModeActive = false;
        if (restoreIdleVisual && ball != null) {
            ball.setEdgeSnapPreview(false);
            ball.setOrbState(FloatingOrbView.STATE_IDLE);
            scheduleBallIdleFade();
        }
    }

    private void promoteArcOneStrokeToBallDrag(float rawX, float rawY) {
        hideRadialArcImmediate();
        ballMoveModeActive = false;
        main.removeCallbacks(exitBallMoveModeTimeout);
        if (ball == null || ballParams == null) return;
        Object rawTag = ball.getTag();
        if (!(rawTag instanceof GestureTouchState)) return;
        GestureTouchState state = (GestureTouchState) rawTag;
        isEdgeTucked = false;
        ballX = clamp(Math.round(rawX), ballSize / 2, screenWidth - ballSize / 2);
        ballY = clamp(Math.round(rawY), ballSize / 2, screenHeight - ballSize / 2);
        ballParams.x = ballX - ballSize / 2;
        ballParams.y = ballY - statusBarTop() - ballSize / 2;
        updateView(ball, ballParams);
        state.isArcMenuGesture = false;
        state.isLongPressMove = true;
        state.downRawX = rawX;
        state.downRawY = rawY;
        state.initialBallX = ballX;
        state.initialBallY = ballY;
        state.wasFlushAgainstSide = ballFlushAgainstSide();
        ball.setVisibility(View.VISIBLE);
        ball.setAlpha(0.95f);
        ball.setOrbState(FloatingOrbView.STATE_MOVING);
        ball.setEdgeSnapPreview(state.wasFlushAgainstSide);
    }

    private void launchWorkbench() {
        hideRadialArcImmediate();
        Intent intent = new Intent(this, MainActivity.class);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        startActivity(intent);
    }

    private void openSidebarRegionOcr() {
        hideRadialArcImmediate();
        hideActionPill();
        hideWordBurst();
        if (translationController != null) translationController.dismiss();
        hideCapsule();
        hideElementPicker();
        startRegionCropCentered();
    }

    private void openScreenInspectFromSidebar() {
        hideRadialArcImmediate();
        if (translationController != null) translationController.dismiss();
        openQuickAsk("◎ 看当前屏", "请分析当前屏幕上的主要内容并给出清晰精炼的关键结论", null, true, true, false);
    }

    private void openFullScreenTranslateFromSidebar() {
        hideRadialArcImmediate();
        hideActionPill();
        hideWordBurst();
        if (quickAskController != null) quickAskController.dismiss();
        if (translationController != null) {
            translationController.translateScreenOrRegion(null);
        }
    }

    private void openQuickAsk(
        String title,
        String initialPrompt,
        Bitmap optionalBitmap,
        boolean defaultIncludeScreen,
        boolean autoSend,
        boolean startVoice
    ) {
        hideRadialArcImmediate();
        hideActionPill();
        hideWordBurst();
        if (translationController != null) translationController.dismiss();
        hideCapsuleImmediate();
        hideElementPicker();
        if (contextAssistant != null) contextAssistant.hideHint();
        if (quickAskController != null) {
            quickAskController.openQuickAsk(
                title,
                initialPrompt,
                optionalBitmap,
                defaultIncludeScreen,
                autoSend,
                startVoice
            );
        }
    }

    private void openTranslateQuickAsk(String sourceText) {
        if (TextUtils.isEmpty(sourceText)) return;
        hideRadialArcImmediate();
        hideActionPill();
        hideWordBurst();
        if (quickAskController != null) quickAskController.dismiss();
        if (contextAssistant != null) contextAssistant.hideHint();
        if (translationController != null) {
            translationController.openTextTranslation(sourceText, "原地精译");
        }
    }

    private void openAgentWorkbench(String agentId, String session) {
        Intent intent = new Intent(this, MainActivity.class);
        intent.setAction(Intent.ACTION_VIEW);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        if (!TextUtils.isEmpty(agentId)) intent.putExtra("reply_agent", agentId);
        if (!TextUtils.isEmpty(session)) intent.putExtra("reply_session", session);
        startActivity(intent);
    }

    private void openAgentVoiceCall(String agentId, String session) {
        Intent intent = new Intent(this, MainActivity.class);
        intent.setAction(Intent.ACTION_VIEW);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        intent.putExtra("reply_agent", TextUtils.isEmpty(agentId) ? "intelligence-hub" : agentId);
        intent.putExtra("reply_session", TextUtils.isEmpty(session) || session.startsWith("overlay:") ? "main" : session);
        intent.putExtra("open_voice_call", true);
        startActivity(intent);
    }

    private void relayBitmapToDesktop(Bitmap bitmap, String label) {
        if (bitmap == null || bitmap.isRecycled()) return;
        Toast.makeText(this, "正在传到电脑…", Toast.LENGTH_SHORT).show();
        OverlayAgentClient.relayToDesktop(this, "", bitmap, label, new OverlayAgentClient.SimpleCallback() {
            @Override
            public void onSuccess(String message) {
                Toast.makeText(AstmoraOverlayService.this, message, Toast.LENGTH_SHORT).show();
            }

            @Override
            public void onError(String message) {
                Toast.makeText(AstmoraOverlayService.this, message, Toast.LENGTH_SHORT).show();
            }
        });
    }

    private void launchAppInMiniWindow(Intent launch, String packageName) {
        OverlayMiniWindowLauncher.launchAppInMiniWindowAsync(
            this,
            launch,
            packageName,
            screenWidth,
            screenHeight,
            sidebarExecutor,
            main
        );
    }

    private void preloadSidebarAppsAsync() {
        if (loadingSidebarApps || sidebarExecutor.isShutdown()) return;
        loadingSidebarApps = true;
        try {
            sidebarExecutor.execute(() -> {
                List<SidebarAppItem> built = buildSidebarAppItems();
                cachedSidebarApps = built;
                loadingSidebarApps = false;
                main.post(() -> {
                    if (arcMenuView != null && !arcMenuView.isClosing()) {
                        arcMenuView.setApps(buildRankedArcApps());
                    }
                });
            });
        } catch (Exception ignored) {
            loadingSidebarApps = false;
        }
    }

    private List<SidebarAppItem> buildSidebarAppItems() {
        PackageManager pm = getPackageManager();
        String selfPkg = getPackageName();
        Intent launcherIntent = new Intent(Intent.ACTION_MAIN);
        launcherIntent.addCategory(Intent.CATEGORY_LAUNCHER);
        List<ResolveInfo> raw = pm.queryIntentActivities(launcherIntent, 0);
        List<String> priorityOrder = Arrays.asList(
            "com.tencent.mm",
            "ai.x.grok",
            "com.ss.android.ugc.aweme",
            "com.eg.android.AlipayGphone",
            "com.sankuai.meituan",
            "com.sankuai.meituan.takeoutnew",
            "com.xingin.xhs",
            "com.tencent.mobileqq",
            "com.taobao.taobao",
            "com.jingdong.app.mall",
            "com.autonavi.minimap",
            "com.android.chrome",
            "com.coloros.filemanager",
            "com.android.filemanager",
            "com.android.mms",
            "com.android.settings"
        );
        Set<String> seen = new HashSet<>();
        List<SidebarAppItem> items = new ArrayList<>();
        for (ResolveInfo info : raw) {
            if (info.activityInfo == null) continue;
            String pkg = info.activityInfo.packageName;
            String cls = info.activityInfo.name;
            if (pkg == null || cls == null || pkg.equals(selfPkg)) continue;
            String key = pkg + "/" + cls;
            if (!seen.add(key)) continue;
            CharSequence label = info.loadLabel(pm);
            Intent launch = new Intent(launcherIntent);
            launch.setClassName(pkg, cls);
            int priority = priorityOrder.indexOf(pkg);
            items.add(new SidebarAppItem(
                pkg,
                label != null ? label.toString() : pkg,
                null,
                launch,
                priority >= 0 ? priority : Integer.MAX_VALUE
            ));
        }
        Collections.sort(items, (a, b) -> {
            int byPriority = Integer.compare(a.priority, b.priority);
            if (byPriority != 0) return byPriority;
            return String.CASE_INSENSITIVE_ORDER.compare(a.label, b.label);
        });
        return items;
    }

    // ==========================================
    // 灵动通知胶囊 (Fluid Cloud Notification Capsule)
    // ==========================================

    public void displayNotificationCapsule(OverlayNotification item) {
        if (item == null || !item.internal) return;
        main.removeCallbacks(hideCapsuleRunnable);
        if (contextAssistant != null) contextAssistant.hideHint();
        if (capsuleHost != null) {
            hideCapsuleImmediate();
        }
        activeCapsuleItem = item;
        clearUnreadNotification();

        boolean useBall = ball != null
            && ball.getVisibility() == View.VISIBLE
            && !agentCursorActive;
        capsuleAnchoredToBall = useBall;
        int availRight = screenWidth - (ballX + ballSize / 2 + dp(8)) - dp(8);
        int availLeft = (ballX - ballSize / 2 - dp(8)) - dp(8);
        capsuleFromLeft = useBall ? (availRight >= availLeft) : (ballX < screenWidth / 2);

        capsule = new LinearLayout(this);
        capsule.setOrientation(LinearLayout.HORIZONTAL);
        capsule.setGravity(Gravity.CENTER_VERTICAL);
        capsule.setPadding(dp(10), dp(9), dp(14), dp(9));
        capsule.setBackground(OverlayTheme.card(this, dp(24), dp(1), true));
        capsule.setClipToOutline(true);

        if (item.icon != null) {
            FrameLayout avatarWrap = new FrameLayout(this);
            avatarWrap.setBackground(OverlayTheme.capsuleBadgeBacking(this, false));
            ImageView iconView = new ImageView(this);
            iconView.setScaleType(ImageView.ScaleType.FIT_CENTER);
            iconView.setImageDrawable(item.icon);
            FrameLayout.LayoutParams iconLp = new FrameLayout.LayoutParams(dp(26), dp(26), Gravity.CENTER);
            avatarWrap.addView(iconView, iconLp);
            capsule.addView(avatarWrap, new LinearLayout.LayoutParams(dp(34), dp(34)));
        } else {
            TextView iconBadge = new TextView(this);
            iconBadge.setText("✦");
            iconBadge.setTextColor(OverlayTheme.brandBright(this));
            iconBadge.setTextSize(15);
            iconBadge.setGravity(Gravity.CENTER);
            iconBadge.setBackground(OverlayTheme.capsuleBadgeBacking(this, true));
            capsule.addView(iconBadge, new LinearLayout.LayoutParams(dp(34), dp(34)));
        }

        LinearLayout textCol = new LinearLayout(this);
        textCol.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams colLp = new LinearLayout.LayoutParams(0, -2, 1f);
        colLp.leftMargin = dp(10);

        String shownTitle = !TextUtils.isEmpty(item.title) ? item.title : item.appName;
        String sourceTag = !TextUtils.isEmpty(item.appName) && !item.appName.equals(shownTitle)
            ? item.appName
            : (item.internal ? "智能助理" : "");

        LinearLayout headerRow = new LinearLayout(this);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);

        TextView titleView = new TextView(this);
        titleView.setText(shownTitle);
        titleView.setTextColor(OverlayTheme.sidebarForeground(this));
        titleView.setTextSize(13);
        titleView.getPaint().setFakeBoldText(true);
        titleView.setSingleLine(true);
        titleView.setEllipsize(TextUtils.TruncateAt.END);
        titleView.setMaxWidth(dp(150));
        headerRow.addView(titleView, new LinearLayout.LayoutParams(-2, -2));

        if (!TextUtils.isEmpty(sourceTag)) {
            TextView sourceView = new TextView(this);
            sourceView.setText(" · " + sourceTag);
            sourceView.setTextColor(
                item.internal ? OverlayTheme.brandBright(this) : OverlayTheme.sidebarMutedForeground(this)
            );
            sourceView.setTextSize(10.5f);
            sourceView.setSingleLine(true);
            sourceView.setEllipsize(TextUtils.TruncateAt.END);
            sourceView.setMaxWidth(dp(72));
            headerRow.addView(sourceView, new LinearLayout.LayoutParams(-2, -2));
        }
        textCol.addView(headerRow, new LinearLayout.LayoutParams(-2, -2));

        if (!TextUtils.isEmpty(item.message)) {
            TextView bodyView = new TextView(this);
            bodyView.setText(item.message);
            bodyView.setTextColor(OverlayTheme.sidebarForeground(this));
            bodyView.setAlpha(0.84f);
            bodyView.setTextSize(12);
            bodyView.setMaxLines(2);
            bodyView.setEllipsize(TextUtils.TruncateAt.END);
            LinearLayout.LayoutParams bodyLp = new LinearLayout.LayoutParams(-2, -2);
            bodyLp.topMargin = dp(2);
            textCol.addView(bodyView, bodyLp);
        }

        capsule.addView(textCol, colLp);

        // Compact inline action chip right inside the capsule
        boolean hasInlineChip = false;
        if ("跨端中转".equals(item.appName)) {
            hasInlineChip = true;
            boolean isUrl = OverlayStashStore.looksLikeUrl(item.message);
            TextView quickBtn = makeCapsuleChip(isUrl ? "打开" : "复制", true);
            quickBtn.setOnClickListener(v -> {
                clearUnreadNotification();
                hideCapsuleImmediate();
                if (isUrl) {
                    OverlayContextAssistant.openUrlSafely(this, item.message);
                } else {
                    ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                    if (cm != null) {
                        cm.setPrimaryClip(ClipData.newPlainText("astmora", item.message));
                        Toast.makeText(this, "已复制电脑发来的内容", Toast.LENGTH_SHORT).show();
                    }
                }
            });
            LinearLayout.LayoutParams btnLp = new LinearLayout.LayoutParams(-2, -2);
            btnLp.leftMargin = dp(8);
            capsule.addView(quickBtn, btnLp);
        } else if (item.internal && !TextUtils.isEmpty(item.replyAgent)) {
            hasInlineChip = true;
            TextView replyBtn = makeCapsuleChip("回复", true);
            replyBtn.setOnClickListener(v -> {
                clearUnreadNotification();
                hideCapsuleImmediate();
                if (quickAskController != null) {
                    quickAskController.openInlineNotificationReply(item);
                }
            });
            LinearLayout.LayoutParams btnLp = new LinearLayout.LayoutParams(-2, -2);
            btnLp.leftMargin = dp(8);
            capsule.addView(replyBtn, btnLp);
        } else if (!item.internal && item.canDirectReply()) {
            hasInlineChip = true;
            TextView aiReplyBtn = makeCapsuleChip("✦ 帮回", true);
            aiReplyBtn.setOnClickListener(v -> {
                clearUnreadNotification();
                hideCapsuleImmediate();
                if (quickAskController != null) {
                    quickAskController.openInlineNotificationReply(item);
                }
            });
            LinearLayout.LayoutParams btnLp = new LinearLayout.LayoutParams(-2, -2);
            btnLp.leftMargin = dp(8);
            capsule.addView(aiReplyBtn, btnLp);
        }

        capsuleHost = new CapsuleHostLayout(
            this,
            capsuleFromLeft,
            dp(8),
            dp(14),
            dp(360),
            new CapsuleHostLayout.InteractionListener() {
                @Override
                public void onTap() {
                    OverlayNotification target = activeCapsuleItem;
                    clearUnreadNotification();
                    hideCapsuleImmediate();
                    if (target == null) return;
                    if ("跨端中转".equals(target.appName)) {
                        if (OverlayStashStore.looksLikeUrl(target.message)) {
                            OverlayContextAssistant.openUrlSafely(AstmoraOverlayService.this, target.message);
                        } else {
                            ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                            if (cm != null) {
                                cm.setPrimaryClip(ClipData.newPlainText("astmora", target.message));
                                Toast.makeText(AstmoraOverlayService.this, "已复制电脑发来的内容", Toast.LENGTH_SHORT).show();
                            }
                        }
                        return;
                    }
                    if (target.internal && !TextUtils.isEmpty(target.replyAgent) && quickAskController != null) {
                        quickAskController.openInlineNotificationReply(target);
                    } else {
                        openNotificationTarget(target);
                    }
                }

                @Override
                public void onSwipeDismiss(float outwardVelocity) {
                    dismissCapsuleBySwipe(outwardVelocity);
                }

                @Override
                public boolean isClosing() {
                    return capsuleClosing;
                }
            }
        );

        int preferredMaxW = hasInlineChip ? dp(304) : dp(276);
        int maxW = Math.min(preferredMaxW, Math.max(dp(220), screenWidth - dp(24)));
        capsuleHost.addView(capsule, new FrameLayout.LayoutParams(maxW, -2));
        capsuleHost.measure(
            View.MeasureSpec.makeMeasureSpec(maxW, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(dp(104), View.MeasureSpec.AT_MOST)
        );
        int capW = maxW;
        int capH = clamp(capsuleHost.getMeasuredHeight(), dp(52), dp(100));

        int posX;
        int posY;
        if (useBall) {
            cancelBallIdleFade();
            ball.triggerNotificationPulse();
            posX = capsuleFromLeft
                ? (ballX + ballSize / 2 + dp(8))
                : (ballX - ballSize / 2 - dp(8) - capW);
            posX = clamp(posX, dp(8), Math.max(dp(8), screenWidth - capW - dp(8)));
            posY = clamp(
                effectiveBallScreenY() - statusBarTop() - capH / 2,
                dp(10),
                Math.max(dp(10), screenHeight - statusBarTop() - capH - dp(14))
            );
        } else {
            posX = capsuleFromLeft
                ? dp(10)
                : Math.max(dp(10), screenWidth - dp(10) - capW);
            posY = clamp(
                effectiveBallScreenY() - statusBarTop() - capH / 2,
                dp(10),
                Math.max(dp(10), screenHeight - statusBarTop() - capH - dp(14))
            );
        }

        capsuleParams = overlayParams(capW, capH, posX, posY);
        addView(capsuleHost, capsuleParams);

        capsuleClosing = false;
        capsule.setPivotX(capsuleFromLeft ? 0f : capW);
        capsule.setPivotY(capH * 0.5f);
        capsule.setTranslationX(capsuleFromLeft ? -dp(14) : dp(14));
        capsule.setScaleX(0.24f);
        capsule.setScaleY(0.52f);
        capsule.setAlpha(0f);
        capsule.animate()
            .translationX(0f)
            .scaleX(1f)
            .scaleY(1f)
            .alpha(1f)
            .setDuration(280L)
            .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f))
            .start();

        main.postDelayed(hideCapsuleRunnable, 4200L);
    }

    private TextView makeCapsuleChip(String text, boolean primary) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextSize(11);
        tv.setPadding(dp(8), dp(4), dp(8), dp(4));
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(12));
        if (primary) {
            bg.setColor(OverlayTheme.brand(this));
            tv.setTextColor(Color.WHITE);
        } else {
            bg.setColor(Color.argb(40, 255, 255, 255));
            tv.setTextColor(OverlayTheme.sidebarForeground(this));
        }
        tv.setBackground(bg);
        return tv;
    }

    private void syncAnchoredCapsuleWithBall() {
        if (capsuleHost == null || capsuleParams == null || !capsuleAnchoredToBall || capsuleClosing || ballParams == null) {
            return;
        }
        int ballCenterParamsY = ballParams.y + ballSize / 2;
        int capH = Math.max(dp(48), capsuleParams.height);
        capsuleParams.y = clamp(
            ballCenterParamsY - capH / 2,
            dp(10),
            Math.max(dp(10), screenHeight - statusBarTop() - capH - dp(14))
        );
        updateView(capsuleHost, capsuleParams);
    }

    private void retractCapsuleToAnchor() {
        if (capsuleHost == null || capsuleClosing) return;
        if (capsule == null) {
            OverlayNotification retained = activeCapsuleItem;
            hideCapsuleImmediate();
            if (retained != null) setUnreadNotification(retained);
            return;
        }
        capsuleClosing = true;
        main.removeCallbacks(hideCapsuleRunnable);
        clearCapsuleBlur();
        final OverlayNotification retained = activeCapsuleItem;
        capsule.animate().cancel();
        capsule.setPivotX(capsuleFromLeft ? 0f : Math.max(capsule.getWidth(), dp(160)));
        capsule.setPivotY(Math.max(capsule.getHeight(), dp(48)) * 0.5f);
        capsule.animate()
            .translationX(capsuleFromLeft ? -dp(12) : dp(12))
            .scaleX(0.22f)
            .scaleY(0.5f)
            .alpha(0f)
            .setDuration(220L)
            .setInterpolator(new PathInterpolator(0.32f, 0f, 0.67f, 0f))
            .withEndAction(() -> {
                hideCapsuleImmediate();
                if (retained != null) {
                    setUnreadNotification(retained);
                } else {
                    scheduleIdleFadeForAnchor();
                }
            })
            .start();
    }

    private void dismissCapsuleBySwipe(float outwardVelocity) {
        if (capsuleHost == null || capsuleClosing) return;
        if (capsule == null) {
            clearUnreadNotification();
            hideCapsuleImmediate();
            scheduleIdleFadeForAnchor();
            return;
        }
        capsuleClosing = true;
        main.removeCallbacks(hideCapsuleRunnable);
        clearCapsuleBlur();
        clearUnreadNotification();
        int width = Math.max(capsule.getWidth(), dp(180));
        boolean fastFling = outwardVelocity > dp(500);
        capsule.animate().cancel();
        capsule.animate()
            .translationX(capsuleFromLeft ? -width * 0.9f : width * 0.9f)
            .scaleX(0.85f)
            .scaleY(0.88f)
            .alpha(0f)
            .setDuration(fastFling ? 130L : 190L)
            .setInterpolator(new DecelerateInterpolator(1.2f))
            .withEndAction(() -> {
                hideCapsuleImmediate();
                scheduleIdleFadeForAnchor();
            })
            .start();
    }

    private void clearCapsuleBlur() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && capsuleHost != null && capsuleParams != null) {
            try {
                capsuleParams.flags &= ~WindowManager.LayoutParams.FLAG_BLUR_BEHIND;
                capsuleParams.setBlurBehindRadius(0);
                updateView(capsuleHost, capsuleParams);
            } catch (Throwable ignored) {}
        }
    }

    private void hideCapsule() {
        hideCapsuleImmediate();
        scheduleIdleFadeForAnchor();
    }

    private void hideCapsuleImmediate() {
        main.removeCallbacks(hideCapsuleRunnable);
        capsuleClosing = false;
        activeCapsuleItem = null;
        if (capsule != null) {
            capsule.animate().cancel();
        }
        if (capsuleHost != null) {
            capsuleHost.animate().cancel();
            removeView(capsuleHost);
            capsuleHost = null;
        }
        capsule = null;
        capsuleParams = null;
    }

    private void scheduleIdleFadeForAnchor() {
        scheduleBallIdleFade();
    }

    private void setUnreadNotification(OverlayNotification item) {
        unreadNotification = item;
        if (item == null) {
            clearUnreadNotification();
            return;
        }
        if (unreadDotAnimator == null) {
            unreadDotAnimator = ValueAnimator.ofFloat(0.25f, 1f);
            unreadDotAnimator.setDuration(900L);
            unreadDotAnimator.setRepeatMode(ValueAnimator.REVERSE);
            // 仅在新未读到达时轻呼吸 3 次即定格静态光晕，杜绝全天候 120Hz 无限刷帧拖慢前台应用
            unreadDotAnimator.setRepeatCount(5);
            unreadDotAnimator.addUpdateListener(anim -> {
                unreadPulse = (Float) anim.getAnimatedValue();
                if (ball != null && ball.getVisibility() == View.VISIBLE) {
                    ball.setUnreadState(true, unreadPulse);
                }
            });
            unreadDotAnimator.addListener(new AnimatorListenerAdapter() {
                @Override
                public void onAnimationEnd(Animator animation) {
                    unreadDotAnimator = null;
                    unreadPulse = 0.62f;
                    if (unreadNotification != null && ball != null) {
                        ball.setUnreadState(true, unreadPulse);
                    }
                }
            });
            unreadDotAnimator.start();
        }
        if (ball != null) ball.setUnreadState(true, unreadPulse);
        scheduleIdleFadeForAnchor();
    }

    private void clearUnreadNotification() {
        unreadNotification = null;
        if (unreadDotAnimator != null) {
            unreadDotAnimator.cancel();
            unreadDotAnimator = null;
        }
        unreadPulse = 0f;
        if (ball != null) ball.setUnreadState(false, 0f);
    }

    private void openNotificationTarget(OverlayNotification item) {
        if (item.internal && !TextUtils.isEmpty(item.replyAgent)) {
            Intent intent = new Intent(this, MainActivity.class);
            intent.setAction(Intent.ACTION_VIEW);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            intent.putExtra("reply_agent", item.replyAgent);
            intent.putExtra(
                "reply_session",
                !TextUtils.isEmpty(item.replySession) ? item.replySession : "main"
            );
            startActivity(intent);
            return;
        }
        if (item.contentIntent != null && sendPendingIntentSafely(item.contentIntent)) {
            return;
        }
        if (!item.internal && !TextUtils.isEmpty(item.packageName)) {
            try {
                Intent launch = getPackageManager().getLaunchIntentForPackage(item.packageName);
                if (launch != null) {
                    launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
                    startActivity(launch);
                    return;
                }
            } catch (Exception ignored) {}
        }
        if (item.internal) {
            launchWorkbench();
        }
    }

    private boolean sendPendingIntentSafely(PendingIntent pendingIntent) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                ActivityOptions options = ActivityOptions.makeBasic()
                    .setPendingIntentBackgroundActivityStartMode(
                        ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED
                    );
                pendingIntent.send(this, 0, null, null, null, null, options.toBundle());
            } else {
                pendingIntent.send();
            }
            return true;
        } catch (Exception error) {
            return false;
        }
    }

    // ==========================================
    // 全能手势系统 (单击最近任务, 双击半弧应用圈, 长按直接移动悬浮球, 上下滑, 拖拽 FV 指针联动)
    // ==========================================

    private static class GestureTouchState {
        float downRawX;
        float downRawY;
        long downTime;
        int initialBallX;
        int initialBallY;
        boolean wasTuckedOnDown;
        boolean doubleTapHoldCandidate;
        boolean startedInMoveMode;
        boolean isArcMenuGesture;
        boolean isLongPressMove;
        boolean wasFlushAgainstSide;
        boolean isDraggingPointer;
        boolean isUpOrDownFling;
        boolean isHorizontalFling;
        boolean isBoxSelecting;
        int boxOriginX;
        int boxOriginY;
        float freezeRawX;
        float freezeRawY;
        float stillRawX;
        float stillRawY;
        float lastRawX;
        float lastRawY;
        Runnable longPressRunnable;
        Runnable boxHoldRunnable;
        Runnable promoteToPointerRunnable;
    }

    private long lastTapTime = 0;
    private final Runnable pendingSingleTapRunnable = () -> {
        String tapAction = OverlayPreferences.getGestureAction(this, OverlayPreferences.KEY_TAP);
        if (!OverlayPreferences.ACTION_SIDEBAR.equals(tapAction)
            && unreadNotification != null
            && capsuleHost == null) {
            OverlayNotification recall = unreadNotification;
            clearUnreadNotification();
            displayNotificationCapsule(recall);
            return;
        }
        // 单击默认打开最近任务列表（可在设置自定义）
        executeConfiguredGesture(OverlayPreferences.KEY_TAP);
    };

    private void executeConfiguredGesture(String prefKey) {
        String action = OverlayPreferences.getGestureAction(this, prefKey);
        if (OverlayPreferences.ACTION_NONE.equals(action)) return;
        if (OverlayPreferences.ACTION_RECENTS.equals(action)) {
            performBallGlobalGesture("recents", "最近任务");
        } else if (OverlayPreferences.ACTION_BACK.equals(action)) {
            performBallGlobalGesture("back", "返回");
        } else if (OverlayPreferences.ACTION_HOME.equals(action)) {
            performBallHomeGesture();
        } else if (OverlayPreferences.ACTION_LOCK.equals(action)) {
            performBallGlobalGesture("lock", "下滑锁屏");
        } else if (OverlayPreferences.ACTION_NOTIFICATIONS.equals(action)) {
            performBallGlobalGesture("notifications", "下拉通知栏");
        } else if (OverlayPreferences.ACTION_HIDE.equals(action)) {
            toggleEdgeTuck();
        } else if (OverlayPreferences.ACTION_QUICK_ASK.equals(action)) {
            openQuickAsk("✦ Astmora 轻聊", "", null, false, false, false);
        } else if (OverlayPreferences.ACTION_SCREEN_INSPECT.equals(action)) {
            openQuickAsk("✦ 看当前屏", "请分析当前屏幕上的主要内容并给出关键结论", null, true, true, false);
        } else if (OverlayPreferences.ACTION_REGION_CROP.equals(action)) {
            openSidebarRegionOcr();
        } else if (OverlayPreferences.ACTION_SIDEBAR.equals(action)) {
            showRadialArcMenu(false);
        } else if (OverlayPreferences.ACTION_LIVE_PET.equals(action)) {
            openHubOverlay(this, false);
        }
    }

    private void attachBallGestures(View view) {
        view.setOnTouchListener((item, event) -> {
            int action = event.getActionMasked();
            float rawX = event.getRawX();
            float rawY = event.getRawY();

            if (action == MotionEvent.ACTION_DOWN) {
                cancelBallIdleFade();
                if (ballImeAnimator != null) {
                    ballImeAnimator.cancel();
                    ballImeAnimator = null;
                }
                hideActionPill();
                hideWordBurst();
                hideCapsule();
                hideRegionPicker();
                boolean wasTucked = isEdgeTucked;
                if (isEdgeTucked) {
                    untuckBallFromEdge();
                }
                if (ballMoveModeActive) {
                    main.removeCallbacks(exitBallMoveModeTimeout);
                    GestureTouchState moveState = new GestureTouchState();
                    moveState.downRawX = rawX;
                    moveState.downRawY = rawY;
                    moveState.stillRawX = rawX;
                    moveState.stillRawY = rawY;
                    moveState.lastRawX = rawX;
                    moveState.lastRawY = rawY;
                    moveState.downTime = event.getEventTime();
                    moveState.wasTuckedOnDown = wasTucked;
                    moveState.startedInMoveMode = true;
                    moveState.isLongPressMove = true;
                    moveState.initialBallX = ballX;
                    moveState.initialBallY = effectiveBallScreenY();
                    moveState.wasFlushAgainstSide = ballFlushAgainstSide();
                    item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    item.setAlpha(0.96f);
                    if (ball != null) {
                        ball.setOrbState(FloatingOrbView.STATE_MOVING);
                        ball.setEdgeSnapPreview(moveState.wasFlushAgainstSide);
                    }
                    item.setTag(moveState);
                    return true;
                }

                if (ball != null) ball.setOrbState(FloatingOrbView.STATE_PRESSED);

                long nowWall = System.currentTimeMillis();
                boolean secondTapWindow = !wasTucked && (nowWall - lastTapTime < 280L);

                GestureTouchState state = new GestureTouchState();
                state.downRawX = rawX;
                state.downRawY = rawY;
                state.stillRawX = rawX;
                state.stillRawY = rawY;
                state.lastRawX = rawX;
                state.lastRawY = rawY;
                state.downTime = event.getEventTime();
                state.wasTuckedOnDown = wasTucked;
                state.doubleTapHoldCandidate = secondTapWindow;
                state.initialBallX = ballX;
                state.initialBallY = effectiveBallScreenY();
                state.boxHoldRunnable = () -> freezeCrossForBox(item, state);
                state.promoteToPointerRunnable = () -> {
                    GestureTouchState cur = (GestureTouchState) item.getTag();
                    if (cur != state || (!cur.isUpOrDownFling && !cur.isHorizontalFling)) return;
                    cur.isHorizontalFling = false;
                    activateBallPointerAiming(
                        item,
                        cur,
                        cur.lastRawX - cur.downRawX,
                        cur.lastRawY - cur.downRawY
                    );
                };

                state.longPressRunnable = () -> {
                    GestureTouchState cur = (GestureTouchState) item.getTag();
                    if (cur != state) return;
                    // 单指长按（及双击第二下按住）：直接进入移动悬浮球模式，拖动即可改变悬浮球位置
                    main.removeCallbacks(pendingSingleTapRunnable);
                    lastTapTime = 0;
                    cur.isLongPressMove = true;
                    cur.wasFlushAgainstSide = ballFlushAgainstSide();
                    item.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                    item.setAlpha(0.92f);
                    if (ball != null) {
                        ball.setOrbState(FloatingOrbView.STATE_MOVING);
                        ball.setEdgeSnapPreview(cur.wasFlushAgainstSide);
                    }
                };

                item.setTag(state);
                main.postDelayed(state.longPressRunnable, secondTapWindow ? 210L : 300L);
                return true;
            }

            GestureTouchState state = (GestureTouchState) item.getTag();
            if (state == null) return false;

            float dx = rawX - state.downRawX;
            float dy = rawY - state.downRawY;
            float absDx = Math.abs(dx);
            float absDy = Math.abs(dy);

            if (action == MotionEvent.ACTION_MOVE) {
                state.lastRawX = rawX;
                state.lastRawY = rawY;
                if (state.isArcMenuGesture) {
                    if (arcMenuView != null) {
                        arcMenuView.onExternalOneStrokeMove(rawX, rawY);
                    }
                    return true;
                }
                if (!state.isLongPressMove && !state.isDraggingPointer && !state.isUpOrDownFling && !state.isHorizontalFling) {
                    if (Math.hypot(dx, dy) > dp(12)) {
                        // 移动超过阈值，取消长按判定
                        main.removeCallbacks(state.longPressRunnable);
                        if (state.doubleTapHoldCandidate) {
                            main.removeCallbacks(pendingSingleTapRunnable);
                            lastTapTime = 0;
                            state.isLongPressMove = true;
                            state.wasFlushAgainstSide = ballFlushAgainstSide();
                            item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            item.setAlpha(0.92f);
                            if (ball != null) {
                                ball.setOrbState(FloatingOrbView.STATE_MOVING);
                                ball.setEdgeSnapPreview(state.wasFlushAgainstSide);
                            }
                        } else {
                            long elapsed = event.getEventTime() - state.downTime;
                            // 快速竖向滑动 -> 上滑桌面 / 下滑锁屏；若停住超过 260ms 再转 FV 指针
                            if (absDy > absDx * 1.35f && elapsed < 260L) {
                                state.isUpOrDownFling = true;
                                main.removeCallbacks(state.promoteToPointerRunnable);
                                main.postDelayed(state.promoteToPointerRunnable, 260L);
                            } else if (absDx > absDy * 1.65f && elapsed < 150L) {
                                // 快速水平短滑 -> 内滑返回/轻聊、外滑贴边半隐；超过 200ms 未松手自动转 FV 指针
                                state.isHorizontalFling = true;
                                main.removeCallbacks(state.promoteToPointerRunnable);
                                main.postDelayed(state.promoteToPointerRunnable, 200L);
                            } else {
                                // 普通拖拽：直接触发 FV 经典箭头联动模式！
                                activateBallPointerAiming(item, state, dx, dy);
                            }
                        }
                    }
                }

                if (state.isLongPressMove) {
                    // 长按拖动小球改位置
                    ballX = clamp(Math.round(state.initialBallX + dx), ballSize / 2, screenWidth - ballSize / 2);
                    ballY = clamp(Math.round(state.initialBallY + dy), ballSize / 2, screenHeight - ballSize / 2);
                    ballParams.x = ballX - ballSize / 2;
                    ballParams.y = ballY - statusBarTop() - ballSize / 2;
                    updateView(ball, ballParams);
                    boolean flush = ballFlushAgainstSide();
                    if (flush != state.wasFlushAgainstSide) {
                        state.wasFlushAgainstSide = flush;
                        if (flush) item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                        if (ball != null) ball.setEdgeSnapPreview(flush);
                    }
                } else if (state.isHorizontalFling) {
                    if (absDy > dp(22) || Math.hypot(dx, dy) > dp(72)) {
                        main.removeCallbacks(state.promoteToPointerRunnable);
                        state.promoteToPointerRunnable.run();
                    } else {
                        int pullX = clamp(Math.round(dx * 0.28f), -dp(14), dp(14));
                        int pulledCenterX = clamp(state.initialBallX + pullX, ballSize / 2, screenWidth - ballSize / 2);
                        ballParams.x = pulledCenterX - ballSize / 2;
                        updateView(ball, ballParams);
                    }
                } else if (state.isUpOrDownFling) {
                    if (absDx > dp(24) && absDx > absDy * 0.9f) {
                        main.removeCallbacks(state.promoteToPointerRunnable);
                        state.promoteToPointerRunnable.run();
                    } else {
                        int pullY = clamp(Math.round(dy * 0.28f), -dp(14), dp(14));
                        int pulledCenterY = clamp(state.initialBallY + pullY, ballSize / 2, screenHeight - ballSize / 2);
                        ballParams.y = pulledCenterY - statusBarTop() - ballSize / 2;
                        updateView(ball, ballParams);
                    }
                } else if (state.isDraggingPointer) {
                    // FV 经典联动：悬浮球跟着手指走，十字在左上；贴边时缩短距离，十字可以出屏碰到边
                    ballX = clamp(Math.round(state.initialBallX + dx), ballSize / 2, screenWidth - ballSize / 2);
                    ballY = clamp(Math.round(state.initialBallY + dy), ballSize / 2, screenHeight - ballSize / 2);
                    ballParams.x = ballX - ballSize / 2;
                    ballParams.y = ballY - statusBarTop() - ballSize / 2;
                    updateView(ball, ballParams);
                    state.lastRawX = rawX;
                    state.lastRawY = rawY;

                    if (!state.isBoxSelecting) {
                        float stillDx = rawX - state.stillRawX;
                        float stillDy = rawY - state.stillRawY;
                        int slop = dp(3);
                        if (stillDx * stillDx + stillDy * stillDy > (float) slop * slop) {
                            state.stillRawX = rawX;
                            state.stillRawY = rawY;
                            main.removeCallbacks(state.boxHoldRunnable);
                            main.postDelayed(state.boxHoldRunnable, BOX_HOLD_MS);
                        }
                        // 十字默认在球左上，不跳到球右边。手指可以伸出屏幕，十字跟着贴到边。
                        int aimX = Math.round(state.initialBallX + dx);
                        int aimY = Math.round(state.initialBallY + dy);
                        int targetPtrX = clamp(aimX - crossOffsetTowardEdge(aimX, screenWidth), 0, screenWidth);
                        int targetPtrY = clamp(aimY - crossOffsetTowardEdge(aimY, screenHeight), 0, screenHeight);
                        movePointer(targetPtrX, targetPtrY);

                        // 移动中按箭头尖端高亮底下的控件
                        Point tip = arrowTip();
                        updateElementPicker(tip.x, tip.y);
                    } else {
                        // 十字已冻住。终点 = 起点 + 停住后的手指位移，不用手指坐标当角
                        int endX = state.boxOriginX + Math.round(rawX - state.freezeRawX);
                        int endY = state.boxOriginY + Math.round(rawY - state.freezeRawY);
                        updateDragRegion(state.boxOriginX, state.boxOriginY, endX, endY);
                    }
                }
                return true;
            }

            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                if (state.longPressRunnable != null) main.removeCallbacks(state.longPressRunnable);
                if (state.boxHoldRunnable != null) main.removeCallbacks(state.boxHoldRunnable);
                if (state.promoteToPointerRunnable != null) main.removeCallbacks(state.promoteToPointerRunnable);
                if (state.startedInMoveMode) {
                    exitBallMoveMode(false);
                }
                if (ball != null) {
                    ball.setEdgeSnapPreview(false);
                    ball.setOrbState(FloatingOrbView.STATE_IDLE);
                }

                if (state.isArcMenuGesture) {
                    if (action == MotionEvent.ACTION_UP && arcMenuView != null) {
                        arcMenuView.onExternalOneStrokeRelease(rawX, rawY);
                    } else {
                        hideRadialArcImmediate();
                        scheduleBallIdleFade();
                    }
                    item.setTag(null);
                    return true;
                }

                item.setAlpha(1.0f);

                if (action == MotionEvent.ACTION_UP) {
                    if (state.isLongPressMove) {
                        if (state.startedInMoveMode && Math.hypot(dx, dy) <= dp(6)) {
                            item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                        }
                        // 拖动改位置：停在松手处；紧贴左右边则进入贴边半隐
                        if (ballFlushAgainstSide()) {
                            tuckBallToEdge(true);
                        } else {
                            isEdgeTucked = false;
                            dockBallAfterDrag();
                            saveBallPosition();
                            scheduleBallIdleFade();
                        }
                    } else if (state.isDraggingPointer) {
                        // 松手：宽高都大于 24dp 留下框选截图，否则原文、炸词和复制
                        Point tip = arrowTip();
                        boolean boxed = state.isBoxSelecting
                            && dragRegionWidth > dp(24)
                            && dragRegionHeight > dp(24);
                        dockBallAfterDrag();
                        saveBallPosition();
                        if (boxed) {
                            hideElementPicker();
                            hidePointer();
                            commitDragRegion();
                        } else {
                            releasePointerAsWords(tip.x, tip.y);
                        }
                        scheduleBallIdleFade();
                    } else if (state.isHorizontalFling) {
                        dockBallAfterDrag();
                        boolean ballOnLeft = state.initialBallX < screenWidth / 2;
                        boolean inward = ballOnLeft ? (dx > dp(16)) : (dx < -dp(16));
                        boolean outward = ballOnLeft ? (dx < -dp(16)) : (dx > dp(16));
                        if (inward) {
                            item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            executeConfiguredGesture(OverlayPreferences.KEY_SWIPE_INWARD);
                        } else if (outward) {
                            item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            executeConfiguredGesture(OverlayPreferences.KEY_SWIPE_OUTWARD);
                        }
                        scheduleBallIdleFade();
                    } else if (state.isUpOrDownFling) {
                        // 上滑默认返回桌面，下滑默认锁屏（可在设置自定义）
                        dockBallAfterDrag();
                        if (dy < -dp(16)) {
                            item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            executeConfiguredGesture(OverlayPreferences.KEY_SWIPE_UP);
                        } else if (dy > dp(16)) {
                            item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            executeConfiguredGesture(OverlayPreferences.KEY_SWIPE_DOWN);
                        }
                        scheduleBallIdleFade();
                    } else {
                        // 点击判定 (位移很小)：即使原先处于贴边半隐，单击也直接进最近任务、双击直接呼出半弧圈
                        if (absDx < dp(8) && absDy < dp(8)) {
                            long now = System.currentTimeMillis();
                            if (now - lastTapTime < 245L) {
                                // 连续双击 -> 默认呼出双层半弧应用圈（可在设置自定义）
                                main.removeCallbacks(pendingSingleTapRunnable);
                                lastTapTime = 0;
                                item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                                executeConfiguredGesture(OverlayPreferences.KEY_DOUBLE_TAP);
                            } else {
                                // 单击 -> 等待 215ms 确认非双击后执行单击动作（默认最近任务列表）
                                lastTapTime = now;
                                item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                                main.postDelayed(pendingSingleTapRunnable, 215L);
                            }
                        }
                    }
                } else if (state.isDraggingPointer) {
                    hideElementPicker();
                    hidePointer();
                    hideRegionPicker();
                    dockBallAfterDrag();
                    scheduleBallIdleFade();
                } else if (state.isUpOrDownFling || state.isHorizontalFling) {
                    dockBallAfterDrag();
                    scheduleBallIdleFade();
                }

                item.setTag(null);
                return true;
            }

            return false;
        });
    }

    private void activateBallPointerAiming(View item, GestureTouchState state, float dx, float dy) {
        state.isUpOrDownFling = false;
        state.isDraggingPointer = true;
        state.stillRawX = state.lastRawX;
        state.stillRawY = state.lastRawY;
        ballX = clamp(Math.round(state.initialBallX + dx), ballSize / 2, screenWidth - ballSize / 2);
        ballY = clamp(Math.round(state.initialBallY + dy), ballSize / 2, screenHeight - ballSize / 2);
        ballParams.x = ballX - ballSize / 2;
        ballParams.y = ballY - statusBarTop() - ballSize / 2;
        updateView(ball, ballParams);
        item.setAlpha(0.42f);
        if (ball != null) ball.setOrbState(FloatingOrbView.STATE_AIMING);
        showPointer();
        int aimX = Math.round(state.initialBallX + dx);
        int aimY = Math.round(state.initialBallY + dy);
        int targetPtrX = clamp(aimX - crossOffsetTowardEdge(aimX, screenWidth), 0, screenWidth);
        int targetPtrY = clamp(aimY - crossOffsetTowardEdge(aimY, screenHeight), 0, screenHeight);
        movePointer(targetPtrX, targetPtrY);
        Point tip = arrowTip();
        updateElementPicker(tip.x, tip.y);
        main.removeCallbacks(state.boxHoldRunnable);
        main.postDelayed(state.boxHoldRunnable, BOX_HOLD_MS);
    }

    private void performBallHomeGesture() {
        if (AstmoraAccessibilityService.performAction("home")) return;
        try {
            Intent home = new Intent(Intent.ACTION_MAIN);
            home.addCategory(Intent.CATEGORY_HOME);
            home.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(home);
        } catch (Exception error) {
            Toast.makeText(this, "未能返回桌面", Toast.LENGTH_SHORT).show();
        }
    }

    private void performBallGlobalGesture(String operation, String label) {
        if (AstmoraAccessibilityService.performAction(operation)) return;
        if ("recents".equals(operation) || "back".equals(operation)) {
            final int keyCode = "recents".equals(operation) ? 187 : 4;
            sidebarExecutor.execute(() -> {
                try {
                    AstmoraAccessibilityService.enableWithRoot(AstmoraOverlayService.this);
                    Process p = new ProcessBuilder("su", "0", "sh", "-c", "input keyevent " + keyCode).start();
                    if (p.waitFor(1500L, java.util.concurrent.TimeUnit.MILLISECONDS) && p.exitValue() == 0) {
                        return;
                    }
                } catch (Exception ignored) {
                }
                main.post(() -> {
                    Toast.makeText(AstmoraOverlayService.this, label + "需要开启无障碍权限", Toast.LENGTH_SHORT).show();
                    try {
                        Intent settings = new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS);
                        settings.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                        startActivity(settings);
                    } catch (Exception ignored) {}
                });
            });
            return;
        }
        Toast.makeText(this, label + "需要开启无障碍权限", Toast.LENGTH_SHORT).show();
        try {
            Intent settings = new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS);
            settings.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(settings);
        } catch (Exception ignored) {}
    }

    // ==========================================
    // FV 悬浮球十字指针 (ArrowPointerView)
    // ==========================================

    public void showPointer() {
        if (pointerView != null) return;
        pointerView = new ArrowPointerView(this, arrowTipInset);
        pointerParams = overlayParams(pointerSize, pointerSize, 0, 0);
        pointerParams.flags |= WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
        placePointerHotspot(pointerX, pointerY);
        addView(pointerView, pointerParams);
    }

    public void hidePointer() {
        main.removeCallbacks(settlePointerColor);
        if (agentPointerGlide != null) {
            agentPointerGlide.cancel();
            agentPointerGlide = null;
        }
        if (pointerView != null) {
            pointerView.animate().cancel();
            removeView(pointerView);
            pointerView = null;
            pointerParams = null;
        }
    }

    public boolean pointerVisible() {
        return pointerView != null;
    }

    public void movePointer(int x, int y) {
        pointerX = clamp(x, 0, screenWidth);
        pointerY = clamp(y, 0, screenHeight);
        if (pointerView != null) pointerView.setAiming(true);
        placePointerHotspot(pointerX, pointerY);
        main.removeCallbacks(settlePointerColor);
        main.postDelayed(settlePointerColor, 220L);
    }

    /** Put the cross center on the screen point. Arms may hang off so the hotspot can touch the bezel. */
    private void placePointerHotspot(int x, int y) {
        if (pointerParams == null) return;
        int minX = -arrowTipInset;
        int minY = -statusBarTop() - arrowTipInset;
        int maxX = Math.max(minX, screenWidth - arrowTipInset);
        int maxY = Math.max(minY, screenHeight - arrowTipInset);
        pointerParams.x = clamp(x - arrowTipInset, minX, maxX);
        pointerParams.y = clamp(y - statusBarTop() - arrowTipInset, minY, maxY);
        if (pointerView != null) updateView(pointerView, pointerParams);
    }

    /**
     * 默认十字在瞄准点左上 46dp。靠近右/下边时把这段距离收到 0，
     * 十字贴着边，但仍在球的左上，不翻到另一侧。
     */
    private int crossOffsetTowardEdge(int aim, int edge) {
        int offset = dp(46);
        int gap = edge - aim;
        if (gap >= offset) return offset;
        if (gap <= 0) return 0;
        return gap;
    }

    public Point pointerPosition() {
        return new Point(pointerX, pointerY);
    }

    /** Agent 操作时把悬浮球收成 FV 十字，交点对准目标点。 */
    public void showAgentCursor(int x, int y, boolean press) {
        Runnable work = () -> showAgentCursorOnMain(x, y, press);
        if (Looper.myLooper() == Looper.getMainLooper()) work.run();
        else main.post(work);
    }

    public void showAgentCursorAtBall() {
        showAgentCursor(ballX, ballY, false);
    }

    private final Runnable restoreBallAfterAgent = this::restoreBallAfterAgentCursor;

    private void showAgentCursorOnMain(int x, int y, boolean press) {
        if (ball == null || ballParams == null) return;
        if (ball.getTag() != null) return;
        agentCursorDismissing = false;
        enterAgentCursorMode();
        int targetX = clamp(x, 0, screenWidth);
        int targetY = clamp(y, 0, screenHeight);
        boolean fresh = pointerView == null;
        int fromX = fresh ? ballX : agentVisualX;
        int fromY = fresh ? ballY : agentVisualY;
        pointerX = targetX;
        pointerY = targetY;
        showPointer();
        if (pointerView != null) {
            pointerView.animate().cancel();
            pointerView.setPivotX(arrowTipInset);
            pointerView.setPivotY(arrowTipInset);
            pointerView.setAlpha(1f);
            if (fresh) {
                pointerView.setScaleX(0.42f);
                pointerView.setScaleY(0.42f);
                pointerView.animate()
                    .scaleX(1f)
                    .scaleY(1f)
                    .setDuration(220)
                    .setInterpolator(new OvershootInterpolator(1.8f))
                    .start();
            } else {
                pointerView.setScaleX(1f);
                pointerView.setScaleY(1f);
            }
        }
        glideAgentPointer(fromX, fromY, targetX, targetY, press);
        main.removeCallbacks(restoreBallAfterAgent);
        main.postDelayed(
            restoreBallAfterAgent,
            press ? AGENT_CURSOR_CLICK_HOLD_MS : AGENT_CURSOR_HOLD_MS
        );
    }

    /** 十字从当前位置滑到目标，停下变黄；点击涟漪在到位后再出现。 */
    private void glideAgentPointer(int fromX, int fromY, int toX, int toY, boolean press) {
        if (agentPointerGlide != null) {
            agentPointerGlide.cancel();
            agentPointerGlide = null;
        }
        main.removeCallbacks(settlePointerColor);
        if (pointerView != null) pointerView.setAiming(true);
        final int generation = ++agentGlideGeneration;
        double distance = Math.hypot(toX - fromX, toY - fromY);
        if (distance < 28) {
            placeAgentPointer(toX, toY);
            if (pointerView != null) pointerView.setAiming(false);
            if (press) pulseAgentClick(toX, toY);
            return;
        }
        long duration = (long) Math.max(180, Math.min(480, distance * 0.42));
        placeAgentPointer(fromX, fromY);
        ValueAnimator animator = ValueAnimator.ofFloat(0f, 1f);
        animator.setDuration(duration);
        animator.setInterpolator(new DecelerateInterpolator(1.8f));
        animator.addUpdateListener(animation -> {
            if (generation != agentGlideGeneration) return;
            float t = (float) animation.getAnimatedValue();
            placeAgentPointer(
                Math.round(fromX + (toX - fromX) * t),
                Math.round(fromY + (toY - fromY) * t)
            );
        });
        animator.addListener(new AnimatorListenerAdapter() {
            private boolean cancelled;

            @Override
            public void onAnimationCancel(Animator animation) {
                cancelled = true;
            }

            @Override
            public void onAnimationEnd(Animator animation) {
                if (agentPointerGlide == animation) agentPointerGlide = null;
                if (cancelled || generation != agentGlideGeneration) return;
                placeAgentPointer(toX, toY);
                if (pointerView != null) pointerView.setAiming(false);
                if (press) pulseAgentClick(toX, toY);
            }
        });
        agentPointerGlide = animator;
        animator.start();
    }

    private void placeAgentPointer(int x, int y) {
        agentVisualX = x;
        agentVisualY = y;
        placePointerHotspot(x, y);
    }

    private void enterAgentCursorMode() {
        agentCursorActive = true;
        hideRadialArcImmediate();
        cancelBallIdleFade();
        if (ball != null) ball.animate().cancel();
        if (ball != null && ball.getVisibility() == View.VISIBLE) {
            ball.setVisibility(View.INVISIBLE);
            ballParams.flags |= WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
            updateView(ball, ballParams);
            agentCursorHidBall = true;
        }
    }

    private void restoreBallAfterAgentCursor() {
        if (!agentCursorActive || agentCursorDismissing) return;
        if (ball != null && ball.getTag() != null) {
            main.postDelayed(restoreBallAfterAgent, 400L);
            return;
        }
        agentCursorDismissing = true;
        if (agentPointerGlide != null) {
            agentPointerGlide.cancel();
            agentPointerGlide = null;
        }
        if (pointerView == null) {
            finishAgentCursorRestore();
            return;
        }
        pointerView.animate().cancel();
        pointerView.setPivotX(arrowTipInset);
        pointerView.setPivotY(arrowTipInset);
        pointerView.animate()
            .alpha(0f)
            .scaleX(0.62f)
            .scaleY(0.62f)
            .setDuration(260)
            .withEndAction(this::finishAgentCursorRestore)
            .start();
    }

    private void finishAgentCursorRestore() {
        if (!agentCursorDismissing) return;
        agentCursorDismissing = false;
        agentCursorActive = false;
        hideAgentClickRing();
        hidePointer();
        if (agentCursorHidBall && ball != null && ballParams != null) {
            ballParams.flags &= ~WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
            ball.setPivotX(ball.getWidth() / 2f);
            ball.setPivotY(ball.getHeight() / 2f);
            ball.setAlpha(0f);
            ball.setScaleX(0.7f);
            ball.setScaleY(0.7f);
            ball.setVisibility(View.VISIBLE);
            updateView(ball, ballParams);
            ball.animate()
                .alpha(1f)
                .scaleX(1f)
                .scaleY(1f)
                .setDuration(240)
                .setInterpolator(new OvershootInterpolator(1.7f))
                .withEndAction(this::scheduleBallIdleFade)
                .start();
        }
        agentCursorHidBall = false;
    }

    private int agentClickGeneration;

    private void pulseAgentClick(int x, int y) {
        agentClickGeneration += 1;
        final int generation = agentClickGeneration;
        if (pointerView != null) {
            pointerView.animate().cancel();
            pointerView.setPivotX(arrowTipInset);
            pointerView.setPivotY(arrowTipInset);
            pointerView.setScaleX(1f);
            pointerView.setScaleY(1f);
            pointerView.setAlpha(1f);
            pointerView.animate()
                .scaleX(0.76f)
                .scaleY(0.76f)
                .setDuration(90)
                .withEndAction(() -> {
                    if (pointerView == null || generation != agentClickGeneration) return;
                    pointerView.animate()
                        .scaleX(1f)
                        .scaleY(1f)
                        .setDuration(240)
                        .setInterpolator(new OvershootInterpolator(2.4f))
                        .start();
                })
                .start();
        }
        hideAgentClickRing();
        spawnClickRing(x, y, dp(26), dp(2), 0.2f, 1.25f, 380, generation, true);
        spawnClickRing(x, y, dp(36), dp(2), 0.35f, 2.4f, 780, generation, false);
    }

    private void spawnClickRing(
        int x,
        int y,
        int size,
        int stroke,
        float from,
        float to,
        long duration,
        int generation,
        boolean primary
    ) {
        View ring = new View(this);
        GradientDrawable drawable = new GradientDrawable();
        drawable.setShape(GradientDrawable.OVAL);
        drawable.setColor(Color.TRANSPARENT);
        drawable.setStroke(stroke, Color.argb(primary ? 235 : 160, 64, 156, 255));
        ring.setBackground(drawable);
        WindowManager.LayoutParams params = overlayParams(
            size,
            size,
            x - size / 2,
            y - statusBarTop() - size / 2
        );
        params.flags |= WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
        if (primary) {
            agentClickRing = ring;
            agentClickRingParams = params;
        } else {
            agentClickHalo = ring;
            agentClickHaloParams = params;
        }
        addView(ring, params);
        ring.setScaleX(from);
        ring.setScaleY(from);
        ring.setAlpha(1f);
        ring.animate().scaleX(to).scaleY(to).alpha(0f).setDuration(duration).withEndAction(() -> {
            if (generation != agentClickGeneration) return;
            if (primary && ring == agentClickRing) {
                removeView(agentClickRing);
                agentClickRing = null;
                agentClickRingParams = null;
            } else if (!primary && ring == agentClickHalo) {
                removeView(agentClickHalo);
                agentClickHalo = null;
                agentClickHaloParams = null;
            }
        }).start();
    }

    private void hideAgentClickRing() {
        if (agentClickRing != null) agentClickRing.animate().cancel();
        if (agentClickHalo != null) agentClickHalo.animate().cancel();
        removeView(agentClickRing);
        removeView(agentClickHalo);
        agentClickRing = null;
        agentClickHalo = null;
        agentClickRingParams = null;
        agentClickHaloParams = null;
    }

    /** Screen point of the drawn arrow tip, not the unclamped pointer anchor. */
    private Point arrowTip() {
        if (pointerParams == null || pointerView == null) return new Point(pointerX, pointerY);
        return new Point(pointerParams.x + arrowTipInset, pointerParams.y + statusBarTop() + arrowTipInset);
    }

    /**
     * True when {@code bounds} is one of this service's own overlay windows.
     * Matched by screen rect, not package, so the workbench app itself can still be picked.
     */
    public static boolean ownsWindow(Rect bounds) {
        AstmoraOverlayService service = instance;
        if (service == null || bounds == null || bounds.isEmpty()) return false;
        int tolerance = service.dp(8);
        return service.sameOverlay(service.ball, service.ballParams, bounds, tolerance)
            || service.sameOverlay(service.arcMenuView, service.arcMenuParams, bounds, tolerance)
            || service.sameOverlay(service.pointerView, service.pointerParams, bounds, tolerance)
            || service.sameOverlay(service.selectionFrame, service.selectionFrameParams, bounds, tolerance)
            || service.sameOverlay(service.selectionLabel, service.selectionLabelParams, bounds, tolerance)
            || service.sameOverlay(service.actionPill, service.actionPillParams, bounds, tolerance)
            || service.sameOverlay(service.capsuleHost, service.capsuleParams, bounds, tolerance)
            || service.sameOverlay(service.capsule, service.capsuleParams, bounds, tolerance)
            || service.sameOverlay(service.regionPicker, service.regionPickerParams, bounds, tolerance)
            || service.sameOverlay(service.wordBurst, service.wordBurstParams, bounds, tolerance)
            || service.sameRectBounds(service.selectionSheet == null ? null : service.selectionSheet.currentWindowBounds(service.statusBarTop()), bounds, tolerance)
            || service.sameRectBounds(service.translationController == null ? null : service.translationController.currentWindowBounds(service.statusBarTop()), bounds, tolerance)
            || service.sameRectBounds(service.quickAskController == null ? null : service.quickAskController.currentWindowBounds(service.statusBarTop()), bounds, tolerance)
            || service.sameOverlay(service.agentClickRing, service.agentClickRingParams, bounds, tolerance)
            || service.sameOverlay(service.agentClickHalo, service.agentClickHaloParams, bounds, tolerance);
    }

    private boolean sameRectBounds(Rect windowBounds, Rect target, int tolerance) {
        if (windowBounds == null || target == null) return false;
        return Math.abs(windowBounds.left - target.left) <= tolerance
            && Math.abs(windowBounds.top - target.top) <= tolerance
            && Math.abs(windowBounds.right - target.right) <= tolerance
            && Math.abs(windowBounds.bottom - target.bottom) <= tolerance;
    }

    private boolean sameOverlay(View view, WindowManager.LayoutParams params, Rect bounds, int tolerance) {
        if (view == null || params == null || bounds == null) return false;
        int width = params.width;
        int height = params.height;
        if (width <= 0) width = Math.max(view.getWidth(), view.getMeasuredWidth());
        if (height <= 0) height = Math.max(view.getHeight(), view.getMeasuredHeight());
        if (width <= 0 || height <= 0) return false;
        int left = params.x;
        int top = params.y + statusBarTop();
        return Math.abs(left - bounds.left) <= tolerance
            && Math.abs(top - bounds.top) <= tolerance
            && Math.abs(left + width - bounds.right) <= tolerance
            && Math.abs(top + height - bounds.bottom) <= tolerance;
    }

    public Point screenSize() {
        return new Point(screenWidth, screenHeight);
    }

    /**
     * FV 悬浮球指针：拖动中是红色十字，停住后变黄。交点锁在 tipInset，
     * 和 arrowTip / 缩放轴心是同一个热点。
     */
    private static class ArrowPointerView extends View {
        private final float tipInset;
        private final Paint edgePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint haloPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint corePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint shadowPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private boolean aiming = true;

        public ArrowPointerView(Context context, float tipInset) {
            super(context);
            this.tipInset = tipInset;
            float density = context.getResources().getDisplayMetrics().density;

            shadowPaint.setStyle(Paint.Style.STROKE);
            shadowPaint.setStrokeCap(Paint.Cap.ROUND);
            shadowPaint.setStrokeWidth(6.2f * density);
            shadowPaint.setColor(Color.argb(72, 0, 0, 0));

            edgePaint.setStyle(Paint.Style.STROKE);
            edgePaint.setStrokeCap(Paint.Cap.ROUND);
            edgePaint.setStrokeWidth(5.1f * density);
            edgePaint.setColor(Color.rgb(28, 28, 30));

            haloPaint.setStyle(Paint.Style.STROKE);
            haloPaint.setStrokeCap(Paint.Cap.ROUND);
            haloPaint.setStrokeWidth(3.55f * density);
            haloPaint.setColor(Color.WHITE);

            corePaint.setStyle(Paint.Style.STROKE);
            corePaint.setStrokeCap(Paint.Cap.ROUND);
            corePaint.setStrokeWidth(1.9f * density);
            corePaint.setColor(Color.rgb(255, 59, 48));
        }

        void setAiming(boolean aiming) {
            if (this.aiming == aiming) return;
            this.aiming = aiming;
            corePaint.setColor(aiming ? Color.rgb(255, 59, 48) : Color.rgb(255, 204, 0));
            invalidate();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            float density = getResources().getDisplayMetrics().density;
            float cx = tipInset;
            float cy = tipInset;
            float arm = Math.min(11f * density, Math.max(8f * density, tipInset - edgePaint.getStrokeWidth()));
            drawArms(canvas, cx + 0.45f * density, cy + 1.15f * density, arm, shadowPaint);
            drawArms(canvas, cx, cy, arm, edgePaint);
            drawArms(canvas, cx, cy, arm, haloPaint);
            drawArms(canvas, cx, cy, arm, corePaint);
        }

        private void drawArms(Canvas canvas, float cx, float cy, float arm, Paint paint) {
            canvas.drawLine(cx - arm, cy, cx + arm, cy, paint);
            canvas.drawLine(cx, cy - arm, cx, cy + arm, paint);
        }
    }

    // ==========================================
    // 停驻识别、操作气泡胶囊与以箭头为原点的框选截图
    // ==========================================

    private void updateElementPicker(int x, int y) {
        if (!AstmoraAccessibilityService.connected()) {
            selectedTarget = null;
            removeView(selectionFrame);
            selectionFrame = null;
            selectionFrameParams = null;
            String message = AstmoraAccessibilityService.enabled(this) ? "无障碍没连上" : "无障碍没开";
            placeSelectionLabel(
                message,
                clamp(x + dp(10), 0, Math.max(0, screenWidth - dp(120))),
                y
            );
            return;
        }
        selectedTarget = AstmoraAccessibilityService.targetAt(x, y);
        if (selectedTarget == null) {
            hideElementPicker();
            return;
        }
        JSONObject bounds = selectedTarget.optJSONObject("bounds");
        if (bounds == null) {
            hideElementPicker();
            return;
        }
        int left = bounds.optInt("left", 0);
        int top = bounds.optInt("top", 0);
        int width = Math.max(dp(4), bounds.optInt("width", 0));
        int height = Math.max(dp(4), bounds.optInt("height", 0));
        int overlayTop = top - statusBarTop();

        if (selectionFrame == null) {
            selectionFrame = new View(this);
            int accent = OverlayTheme.brandBright(this);
            GradientDrawable border = new GradientDrawable();
            border.setCornerRadius(dp(8));
            border.setColor(Color.argb(30, Color.red(accent), Color.green(accent), Color.blue(accent)));
            border.setStroke(Math.max(2, dp(2)), Color.argb(228, Color.red(accent), Color.green(accent), Color.blue(accent)));
            selectionFrame.setBackground(border);
            selectionFrameParams = overlayParams(width, height, left, overlayTop);
            selectionFrameParams.flags |= WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
            addView(selectionFrame, selectionFrameParams);
        } else {
            selectionFrameParams.width = width;
            selectionFrameParams.height = height;
            selectionFrameParams.x = left;
            selectionFrameParams.y = overlayTop;
            updateView(selectionFrame, selectionFrameParams);
        }

        String text = selectedTarget.optString("text", "").trim();
        if (text.isEmpty()) text = selectedTarget.optString("role", "元素");
        String shortLabel = text.length() > 22 ? text.substring(0, 22) + "…" : text;
        placeSelectionLabel(shortLabel, left, top - dp(28));
    }

    private void placeSelectionLabel(String text, int screenX, int screenY) {
        int left = clamp(screenX, dp(6), Math.max(dp(6), screenWidth - dp(48)));
        int overlayTop = Math.max(dp(4), screenY - statusBarTop());
        if (selectionLabel == null) {
            selectionLabel = new TextView(this);
            selectionLabel.setTextColor(Color.rgb(246, 248, 247));
            selectionLabel.setTextSize(11);
            selectionLabel.setSingleLine(true);
            selectionLabel.setEllipsize(TextUtils.TruncateAt.END);
            selectionLabel.setMaxWidth(Math.round(screenWidth * 0.68f));
            selectionLabel.setPadding(dp(8), dp(4), dp(8), dp(4));
            GradientDrawable labelBg = new GradientDrawable();
            labelBg.setColor(Color.argb(236, 18, 22, 20));
            labelBg.setCornerRadius(dp(10));
            labelBg.setStroke(1, OverlayTheme.brandBright(this));
            selectionLabel.setBackground(labelBg);
            selectionLabelParams = overlayParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                left,
                overlayTop
            );
            selectionLabelParams.flags |= WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
            addView(selectionLabel, selectionLabelParams);
        } else {
            selectionLabelParams.x = left;
            selectionLabelParams.y = overlayTop;
            updateView(selectionLabel, selectionLabelParams);
        }
        selectionLabel.setText(text);
    }

    private void hideElementPicker() {
        removeView(selectionLabel);
        removeView(selectionFrame);
        selectionLabel = null;
        selectionFrame = null;
        selectionLabelParams = null;
        selectionFrameParams = null;
    }

    private void showActionPill(int atX, int atY) {
        hideActionPill();
        actionPill = new LinearLayout(this) {
            @Override
            public boolean onTouchEvent(MotionEvent event) {
                if (event.getActionMasked() == MotionEvent.ACTION_OUTSIDE) {
                    hideActionPill();
                    hideElementPicker();
                    hidePointer();
                    return true;
                }
                return super.onTouchEvent(event);
            }
        };
        actionPill.setOrientation(LinearLayout.HORIZONTAL);
        actionPill.setGravity(Gravity.CENTER_VERTICAL);
        actionPill.setPadding(dp(6), dp(5), dp(6), dp(5));
        actionPill.setBackground(OverlayTheme.card(this, dp(18), dp(1), true));

        final String targetText = selectedTarget != null ? selectedTarget.optString("text", "").trim() : "";

        // 1) 炸词 / 提字
        addPillChip("🔍 炸词", true, v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            releasePointerAsWords(atX, atY);
        });

        // 2) 翻译（有文本直译，无文本取框选区域翻译）
        addPillChip("译 翻译", false, v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            JSONObject bounds = selectedTarget != null ? selectedTarget.optJSONObject("bounds") : null;
            hideActionPill();
            hideElementPicker();
            hidePointer();
            if (!targetText.isEmpty()) {
                openTranslateQuickAsk(targetText);
            } else if (bounds != null && bounds.optInt("width") > 8 && bounds.optInt("height") > 8 && translationController != null) {
                Rect r = new Rect(
                    bounds.optInt("left"),
                    bounds.optInt("top"),
                    bounds.optInt("left") + bounds.optInt("width"),
                    bounds.optInt("top") + bounds.optInt("height")
                );
                translationController.translateScreenOrRegion(r);
            } else {
                startRegionCropAt(pointerX, pointerY);
            }
        });

        // 3) 复制（有文本时）
        if (!targetText.isEmpty()) {
            addPillChip("📋 复制", false, v -> {
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                if (cm != null) {
                    cm.setPrimaryClip(ClipData.newPlainText("astmora", targetText));
                }
                Toast.makeText(this, "已复制", Toast.LENGTH_SHORT).show();
                hideActionPill();
                hideElementPicker();
                hidePointer();
            });
        }

        // 4) 框选
        addPillChip("⛶ 框选", false, v -> {
            hideActionPill();
            hideElementPicker();
            hidePointer();
            startRegionCropAt(pointerX, pointerY);
        });

        // 5) 点击
        addPillChip("👆 点击", false, v -> {
            hideActionPill();
            hideElementPicker();
            hidePointer();
            AstmoraAccessibilityService.clickAt(pointerX, pointerY, false);
        });

        // 6) 关闭
        addPillChip("✕", false, v -> {
            hideActionPill();
            hideElementPicker();
            hidePointer();
        });

        actionPillParams = overlayParams(
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.WRAP_CONTENT
        );
        actionPillParams.flags |= WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH;
        actionPillParams.x = clamp(atX - dp(128), dp(8), Math.max(dp(8), screenWidth - dp(290)));
        actionPillParams.y = clamp(atY - statusBarTop() + dp(16), dp(10), screenHeight - dp(72));
        addView(actionPill, actionPillParams);
    }

    private void addPillChip(String text, boolean primary, View.OnClickListener listener) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextSize(11.5f);
        tv.setSingleLine(true);
        tv.setGravity(Gravity.CENTER);
        tv.setPadding(dp(9), dp(5), dp(9), dp(5));
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(11));
        if (primary) {
            bg.setColor(OverlayTheme.brand(this));
            tv.setTextColor(OverlayTheme.onBrand(this));
            tv.getPaint().setFakeBoldText(true);
        } else {
            bg.setColor(OverlayTheme.dark(this) ? Color.argb(46, 255, 255, 255) : Color.argb(145, 236, 239, 238));
            bg.setStroke(1, OverlayTheme.border(this));
            tv.setTextColor(OverlayTheme.sidebarForeground(this));
        }
        tv.setBackground(bg);
        tv.setOnClickListener(listener);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2);
        lp.rightMargin = dp(4);
        actionPill.addView(tv, lp);
    }

    private void hideActionPill() {
        if (actionPill != null) {
            removeView(actionPill);
            actionPill = null;
        }
    }

    // ==========================================
    // 区域框选截图与 OCR (RegionPickerView)
    // ==========================================

    private void releasePointerAsWords(int tipX, int tipY) {
        String text = selectedTarget != null ? selectedTarget.optString("text", "").trim() : "";
        JSONObject bounds = selectedTarget != null ? selectedTarget.optJSONObject("bounds") : null;
        hideElementPicker();
        hidePointer();
        hideActionPill();
        hideRegionPicker();
        if (!text.isEmpty()) {
            showWordBurst(text, tipX, tipY);
            return;
        }
        if (bounds != null && bounds.optInt("width") > 0 && bounds.optInt("height") > 0) {
            Rect screen = new Rect(
                bounds.optInt("left"),
                bounds.optInt("top"),
                bounds.optInt("left") + bounds.optInt("width"),
                bounds.optInt("top") + bounds.optInt("height")
            );
            Toast.makeText(this, "正在识别…", Toast.LENGTH_SHORT).show();
            AstmoraAccessibilityService.recognizeRegion(screen, new AstmoraAccessibilityService.Completion() {
                @Override
                public void accept(JSONObject result) {
                    String recognized = result != null ? result.optString("text", "").trim() : "";
                    if (recognized.isEmpty()) {
                        Toast.makeText(AstmoraOverlayService.this, "这里没有文字", Toast.LENGTH_SHORT).show();
                        return;
                    }
                    showWordBurst(recognized, tipX, tipY);
                }

                @Override
                public void reject(String code) {
                    Toast.makeText(AstmoraOverlayService.this, "识别失败: " + code, Toast.LENGTH_SHORT).show();
                }
            });
            return;
        }
        Toast.makeText(this, "这里没有文字", Toast.LENGTH_SHORT).show();
    }

    private void showWordBurst(String text, int tipX, int tipY) {
        hideWordBurst();
        if (translationController != null) translationController.dismiss();
        if (quickAskController != null) quickAskController.dismiss();
        if (selectionSheet != null) {
            selectionSheet.show(text, tipX, tipY);
        }
    }

    private void hideWordBurst() {
        if (selectionSheet != null) {
            selectionSheet.dismiss();
        }
        removeView(wordBurst);
        wordBurst = null;
        wordBurstParams = null;
    }

    static ArrayList<String> burstWords(String text) {
        return new ArrayList<>(OverlaySelectionSheet.tokenizeWords(text));
    }

    /** 停住约 800ms：十字冻在原地，这一点是框选起点。 */
    private void freezeCrossForBox(View item, GestureTouchState state) {
        GestureTouchState current = (GestureTouchState) item.getTag();
        if (current != state || !state.isDraggingPointer || state.isBoxSelecting || state.isLongPressMove) return;
        Point tip = arrowTip();
        state.isBoxSelecting = true;
        state.boxOriginX = tip.x;
        state.boxOriginY = tip.y;
        state.freezeRawX = state.lastRawX;
        state.freezeRawY = state.lastRawY;
        if (pointerView != null) pointerView.setAiming(false);
        item.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
        hideElementPicker();
    }

    private void updateDragRegion(int originX, int originY, int endX, int endY) {
        int left = clamp(Math.min(originX, endX), 0, screenWidth);
        int right = clamp(Math.max(originX, endX), 0, screenWidth);
        int top = clamp(Math.min(originY, endY) - statusBarTop(), 0, screenHeight);
        int bottom = clamp(Math.max(originY, endY) - statusBarTop(), 0, screenHeight);
        if (right < left) right = left;
        if (bottom < top) bottom = top;
        dragRegionWidth = right - left;
        dragRegionHeight = bottom - top;
        if (dragRegionWidth < 2 && dragRegionHeight < 2) return;
        if (regionPicker == null) {
            regionPicker = new RegionPickerView(this);
            bindRegionPickerActions(regionPicker);
            regionPickerParams = overlayParams(screenWidth, screenHeight, 0, 0);
            regionPickerParams.flags |= WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
            addView(regionPicker, regionPickerParams);
        }
        regionPicker.setDragging(true);
        regionPicker.initSelection(left, top, right, bottom);
    }

    private void commitDragRegion() {
        if (regionPicker == null || regionPickerParams == null) return;
        regionPicker.setDragging(false);
        regionPickerParams.flags &= ~(WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
            | WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);
        updateView(regionPicker, regionPickerParams);
        regionPicker.requestFocus();
    }

    private void startRegionCropCentered() {
        if (regionPicker != null) hideRegionPicker();
        regionPicker = new RegionPickerView(this);
        int cropW = Math.round(screenWidth * 0.80f);
        int cropH = Math.round(screenHeight * 0.34f);
        int left = (screenWidth - cropW) / 2;
        int top = clamp(Math.round(screenHeight * 0.24f), dp(48), Math.max(dp(48), screenHeight - cropH - dp(80)));
        regionPicker.initSelection(left, top, left + cropW, top + cropH);
        bindRegionPickerActions(regionPicker);
        regionPickerParams = overlayParams(screenWidth, screenHeight, 0, 0);
        regionPickerParams.flags &= ~WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
        addView(regionPicker, regionPickerParams);
        regionPicker.requestFocus();
    }

    private void startRegionCropAt(int originX, int originY) {
        if (regionPicker != null) hideRegionPicker();
        regionPicker = new RegionPickerView(this);

        // 以准星焦点为中心展开合理选框（同时支持手指在空白处单指重画任意区域）
        int cropW = Math.min(Math.round(screenWidth * 0.72f), dp(276));
        int cropH = Math.min(Math.round(screenHeight * 0.28f), dp(196));
        int left = clamp(originX - cropW / 2, dp(12), Math.max(dp(12), screenWidth - cropW - dp(12)));
        int top = clamp(originY - statusBarTop() - cropH / 2, dp(40), Math.max(dp(40), screenHeight - cropH - dp(72)));
        regionPicker.initSelection(left, top, left + cropW, top + cropH);

        bindRegionPickerActions(regionPicker);

        regionPickerParams = overlayParams(screenWidth, screenHeight, 0, 0);
        regionPickerParams.flags &= ~WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
        addView(regionPicker, regionPickerParams);
        regionPicker.requestFocus();
    }

    private void bindRegionPickerActions(RegionPickerView picker) {
        picker.setActionListener(new RegionActionListener() {
            @Override
            public void onAction(String action, Rect region) {
                hideRegionPicker();
                if (RegionPickerView.ACTION_OCR.equals(action)) {
                    runRegionOcr(region);
                } else if (RegionPickerView.ACTION_ASK_AI.equals(action)) {
                    runRegionAskAi(region);
                } else if (RegionPickerView.ACTION_TRANSLATE.equals(action)) {
                    runRegionTranslate(region);
                } else if (RegionPickerView.ACTION_PIN.equals(action)) {
                    runRegionPin(region);
                } else if (RegionPickerView.ACTION_RELAY.equals(action)) {
                    runRegionRelayDesktop(region);
                }
            }

            @Override
            public void onCancel() {
                hideRegionPicker();
            }
        });
    }

    private Rect toScreenRegion(Rect viewRegion) {
        return new Rect(
            viewRegion.left,
            viewRegion.top + statusBarTop(),
            viewRegion.right,
            viewRegion.bottom + statusBarTop()
        );
    }

    private void runRegionAskAi(Rect viewRegion) {
        final Rect screenRegion = toScreenRegion(viewRegion);
        Toast.makeText(this, "正在截取选区给 Astmora…", Toast.LENGTH_SHORT).show();
        main.postDelayed(() -> AstmoraAccessibilityService.captureRegionBitmap(
            screenRegion,
            new AstmoraAccessibilityService.BitmapCompletion() {
                @Override
                public void accept(Bitmap bitmap) {
                    OverlayStashStore.addImage(AstmoraOverlayService.this, bitmap, "框选问 AI", OverlayStashStore.SOURCE_CROP);
                    openQuickAsk("✦ 框选问 AI", "请帮我解读这张截图中的内容", bitmap, false, false, false);
                    if (!bitmap.isRecycled()) bitmap.recycle();
                }

                @Override
                public void reject(String code) {
                    Toast.makeText(AstmoraOverlayService.this, "截取选区失败: " + code, Toast.LENGTH_SHORT).show();
                }
            }
        ), 60L);
    }

    private void runRegionTranslate(Rect viewRegion) {
        final Rect screenRegion = toScreenRegion(viewRegion);
        if (translationController != null) {
            translationController.translateScreenOrRegion(screenRegion);
        }
    }

    private void runRegionPin(Rect viewRegion) {
        final Rect screenRegion = toScreenRegion(viewRegion);
        main.postDelayed(() -> AstmoraAccessibilityService.captureRegionBitmap(
            screenRegion,
            new AstmoraAccessibilityService.BitmapCompletion() {
                @Override
                public void accept(Bitmap bitmap) {
                    OverlayStashStore.addImage(AstmoraOverlayService.this, bitmap, "屏幕贴图", OverlayStashStore.SOURCE_CROP);
                    if (pinnedImageManager != null) {
                        pinnedImageManager.pinBitmap(
                            bitmap,
                            screenRegion.left,
                            Math.max(dp(24), screenRegion.top - statusBarTop()),
                            screenWidth,
                            screenHeight
                        );
                    }
                    if (!bitmap.isRecycled()) bitmap.recycle();
                }

                @Override
                public void reject(String code) {
                    Toast.makeText(AstmoraOverlayService.this, "贴图截取失败: " + code, Toast.LENGTH_SHORT).show();
                }
            }
        ), 60L);
    }

    private void runRegionRelayDesktop(Rect viewRegion) {
        final Rect screenRegion = toScreenRegion(viewRegion);
        main.postDelayed(() -> AstmoraAccessibilityService.captureRegionBitmap(
            screenRegion,
            new AstmoraAccessibilityService.BitmapCompletion() {
                @Override
                public void accept(Bitmap bitmap) {
                    OverlayStashStore.addImage(AstmoraOverlayService.this, bitmap, "传电脑截图", OverlayStashStore.SOURCE_CROP);
                    relayBitmapToDesktop(bitmap, "框选截图");
                    if (!bitmap.isRecycled()) bitmap.recycle();
                }

                @Override
                public void reject(String code) {
                    Toast.makeText(AstmoraOverlayService.this, "截取选区失败: " + code, Toast.LENGTH_SHORT).show();
                }
            }
        ), 60L);
    }

    private void hideRegionPicker() {
        dragRegionWidth = 0;
        dragRegionHeight = 0;
        if (regionPicker != null) {
            removeView(regionPicker);
            regionPicker = null;
            regionPickerParams = null;
        }
    }

    private void runRegionOcr(Rect viewRegion) {
        Rect screenRegion = new Rect(
            viewRegion.left,
            viewRegion.top + statusBarTop(),
            viewRegion.right,
            viewRegion.bottom + statusBarTop()
        );
        Toast.makeText(this, "正在识别截屏框选区域…", Toast.LENGTH_SHORT).show();
        AstmoraAccessibilityService.recognizeRegion(screenRegion, new AstmoraAccessibilityService.Completion() {
            @Override
            public void accept(JSONObject result) {
                String text = result != null ? result.optString("text", "").trim() : "";
                if (text.isEmpty()) {
                    Toast.makeText(AstmoraOverlayService.this, "框选区域未识别到文字", Toast.LENGTH_SHORT).show();
                    return;
                }
                int tipX = screenRegion.centerX();
                int tipY = screenRegion.centerY();
                showWordBurst(text, tipX, tipY);
            }

            @Override
            public void reject(String code) {
                Toast.makeText(AstmoraOverlayService.this, "识别失败: " + code, Toast.LENGTH_SHORT).show();
            }
        });
    }

    // ==========================================
    // 辅助计算与吸附
    // ==========================================

    private void dockBallAfterDrag() {
        if (ball == null || ballParams == null) return;
        int minX = ballSize / 2;
        int maxX = Math.max(minX, screenWidth - ballSize / 2);
        int minY = ballSize / 2;
        int maxY = Math.max(minY, screenHeight - ballSize / 2);
        ballX = clamp(ballX, minX, maxX);
        ballY = clamp(ballY, minY, maxY);
        if (isEdgeTucked) {
            boolean onLeft = ballX <= screenWidth / 2;
            ballParams.x = onLeft
                ? -Math.round(ballSize * 0.52f)
                : (screenWidth - Math.round(ballSize * 0.48f));
        } else {
            ballParams.x = ballX - ballSize / 2;
        }
        ballParams.y = effectiveBallScreenY() - statusBarTop() - ballSize / 2;
        updateView(ball, ballParams);
    }

    /** 球心离左右极限在 8dp 内算贴边，松手才收成白条。 */
    private boolean ballFlushAgainstSide() {
        int slack = dp(8);
        int leftLimit = ballSize / 2;
        int rightLimit = screenWidth - ballSize / 2;
        return ballX <= leftLimit + slack || ballX >= rightLimit - slack;
    }

    private void saveBallPosition() {
        getSharedPreferences(PREFS, MODE_PRIVATE).edit()
            .putInt("ball_x", ballX)
            .putInt("ball_y", ballY)
            .apply();
    }

    private void cancelBallIdleFade() {
        main.removeCallbacks(ballIdleFade);
        if (ball != null) {
            ball.animate().cancel();
            ball.setAlpha(1.0f);
        }
    }

    private void scheduleBallIdleFade() {
        main.removeCallbacks(ballIdleFade);
        if (ball != null) main.postDelayed(ballIdleFade, 2400L);
    }

    private int statusBarTop() {
        int resourceId = getResources().getIdentifier("status_bar_height", "dimen", "android");
        return resourceId > 0 ? getResources().getDimensionPixelSize(resourceId) : 0;
    }

    private WindowManager.LayoutParams overlayParams(int width, int height, int x, int y) {
        WindowManager.LayoutParams params = new WindowManager.LayoutParams(
            width,
            height,
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
                : WindowManager.LayoutParams.TYPE_PHONE,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT
        );
        params.gravity = Gravity.TOP | Gravity.START;
        params.x = x;
        params.y = y;
        return params;
    }

    private WindowManager.LayoutParams overlayParams(int width, int height) {
        return overlayParams(width, height, 0, 0);
    }

    private WindowManager.LayoutParams overlayParams(int size, int x, int y) {
        return overlayParams(size, size, x, y);
    }

    private void addView(View view, WindowManager.LayoutParams params) {
        try {
            windows.addView(view, params);
        } catch (Exception ignored) {}
    }

    private void updateView(View view, WindowManager.LayoutParams params) {
        try {
            windows.updateViewLayout(view, params);
        } catch (Exception ignored) {}
    }

    private void removeView(View view) {
        if (view == null || windows == null) return;
        try {
            windows.removeView(view);
        } catch (Exception ignored) {}
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    private static int clamp(int value, int minimum, int maximum) {
        if (value < minimum) return minimum;
        if (value > maximum) return maximum;
        return value;
    }


    static final class OverlayTheme {
        private OverlayTheme() {}

        private static String mode(Context context) {
            return context.getSharedPreferences("astmora_workbench", Context.MODE_PRIVATE)
                .getString("theme_mode", "system");
        }

        static boolean dark(Context context) {
            String current = mode(context);
            if ("light".equals(current)) return false;
            if ("system".equals(current)) {
                int night = context.getResources().getConfiguration().uiMode
                    & android.content.res.Configuration.UI_MODE_NIGHT_MASK;
                return night == android.content.res.Configuration.UI_MODE_NIGHT_YES;
            }
            return true;
        }

        private static int baseDarkSurfaceRgb(Context context) {
            String current = mode(context);
            if ("terracotta".equals(current)) return Color.rgb(38, 37, 35);
            if ("midnight".equals(current)) return Color.rgb(28, 30, 39);
            if ("slate".equals(current)) return Color.rgb(47, 51, 61);
            if ("zinc".equals(current)) return Color.rgb(31, 31, 34);
            if ("pureBlack".equals(current)) return Color.rgb(10, 10, 10);
            return Color.rgb(30, 33, 32);
        }

        static int surface(Context context) {
            if (!dark(context)) return Color.argb(248, 255, 255, 255);
            int base = baseDarkSurfaceRgb(context);
            return Color.argb(245, Color.red(base), Color.green(base), Color.blue(base));
        }

        static int foreground(Context context) {
            return dark(context) ? Color.rgb(250, 250, 250) : Color.rgb(26, 26, 30);
        }

        static int sidebarForeground(Context context) {
            return dark(context) ? Color.rgb(246, 248, 247) : Color.rgb(26, 28, 27);
        }

        static int sidebarMutedForeground(Context context) {
            if (!dark(context)) return Color.rgb(113, 113, 122);
            String current = mode(context);
            if ("terracotta".equals(current)) return Color.rgb(173, 169, 165);
            if ("midnight".equals(current)) return Color.rgb(154, 157, 176);
            if ("slate".equals(current)) return Color.rgb(200, 204, 216);
            if ("zinc".equals(current) || "pureBlack".equals(current)) return Color.rgb(161, 161, 170);
            return Color.rgb(161, 165, 164);
        }

        static int brand(Context context) {
            if (!dark(context)) return Color.rgb(32, 116, 74);
            String current = mode(context);
            if ("terracotta".equals(current)) return Color.rgb(217, 119, 87);
            if ("midnight".equals(current)) return Color.rgb(59, 111, 207);
            if ("slate".equals(current)) return Color.rgb(137, 180, 250);
            if ("zinc".equals(current)) return Color.rgb(228, 228, 231);
            return Color.rgb(32, 116, 74);
        }

        static int onBrand(Context context) {
            if (!dark(context)) return Color.WHITE;
            String current = mode(context);
            if ("zinc".equals(current) || "slate".equals(current)) {
                return Color.rgb(24, 24, 27);
            }
            return Color.WHITE;
        }

        static int brandBright(Context context) {
            if (!dark(context)) return Color.rgb(35, 153, 86);
            String current = mode(context);
            if ("terracotta".equals(current)) return Color.rgb(232, 154, 127);
            if ("midnight".equals(current)) return Color.rgb(126, 170, 235);
            if ("slate".equals(current)) return Color.rgb(180, 208, 252);
            if ("zinc".equals(current)) return Color.rgb(250, 250, 250);
            return Color.rgb(124, 203, 160);
        }

        static int border(Context context) {
            if (!dark(context)) return Color.argb(220, 228, 228, 231);
            String current = mode(context);
            if ("terracotta".equals(current)) return Color.argb(220, 54, 51, 47);
            if ("midnight".equals(current)) return Color.argb(220, 46, 48, 64);
            if ("slate".equals(current)) return Color.argb(220, 63, 68, 84);
            if ("zinc".equals(current)) return Color.argb(220, 48, 48, 54);
            if ("pureBlack".equals(current)) return Color.argb(220, 36, 36, 36);
            return Color.argb(220, 58, 64, 63);
        }

        static boolean blurSupported(Context context) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return false;
            try {
                WindowManager wm = context.getSystemService(WindowManager.class);
                return wm != null && wm.isCrossWindowBlurEnabled();
            } catch (Throwable ignored) {
                return false;
            }
        }

        static GradientDrawable sidebarCard(Context context, float radiusPx, int strokePx) {
            boolean dark = dark(context);
            boolean blur = blurSupported(context);
            GradientDrawable bg = new GradientDrawable();
            if (dark) {
                int base = baseDarkSurfaceRgb(context);
                bg.setColor(Color.argb(blur ? 148 : 210, Color.red(base), Color.green(base), Color.blue(base)));
            } else {
                bg.setColor(Color.argb(blur ? 142 : 204, 248, 250, 249));
            }
            bg.setCornerRadius(radiusPx);
            bg.setStroke(
                Math.max(1, strokePx),
                dark ? Color.argb(46, 255, 255, 255) : Color.argb(138, 255, 255, 255)
            );
            return bg;
        }

        static GradientDrawable sidebarActionTile(Context context) {
            boolean dark = dark(context);
            GradientDrawable bg = new GradientDrawable();
            bg.setColor(dark ? Color.argb(22, 255, 255, 255) : Color.argb(96, 255, 255, 255));
            bg.setCornerRadius(dp(context, 12));
            bg.setStroke(
                1,
                dark ? Color.argb(30, 255, 255, 255) : Color.argb(120, 255, 255, 255)
            );
            return bg;
        }

        static int sidebarDivider(Context context) {
            return dark(context) ? Color.argb(24, 255, 255, 255) : Color.argb(18, 24, 28, 27);
        }

        static GradientDrawable footerCard(Context context) {
            GradientDrawable bg = new GradientDrawable();
            bg.setColor(dark(context) ? Color.argb(18, 255, 255, 255) : Color.argb(84, 255, 255, 255));
            bg.setCornerRadius(dp(context, 14));
            return bg;
        }

        private static float dp(Context context, int value) {
            return Math.round(value * context.getResources().getDisplayMetrics().density);
        }

        static GradientDrawable capsuleBadgeBacking(Context context, boolean internal) {
            boolean dark = dark(context);
            GradientDrawable bg = new GradientDrawable();
            bg.setShape(GradientDrawable.OVAL);
            if (internal) {
                int accent = brandBright(context);
                bg.setColor(Color.argb(dark ? 44 : 28, Color.red(accent), Color.green(accent), Color.blue(accent)));
                bg.setStroke(Math.round(dp(context, 1)), Color.argb(dark ? 96 : 64, Color.red(accent), Color.green(accent), Color.blue(accent)));
            } else {
                bg.setColor(dark ? Color.argb(28, 255, 255, 255) : Color.argb(110, 255, 255, 255));
                bg.setStroke(Math.round(dp(context, 1)), dark ? Color.argb(38, 255, 255, 255) : Color.argb(140, 255, 255, 255));
            }
            return bg;
        }

        static GradientDrawable card(Context context, float radiusPx, int strokePx) {
            return card(context, radiusPx, strokePx, false);
        }

        static GradientDrawable card(Context context, float radiusPx, int strokePx, boolean frostedGlass) {
            GradientDrawable bg = new GradientDrawable();
            if (frostedGlass) {
                boolean dark = dark(context);
                boolean blur = blurSupported(context);
                if (dark) {
                    int base = baseDarkSurfaceRgb(context);
                    bg.setColor(Color.argb(blur ? 156 : 216, Color.red(base), Color.green(base), Color.blue(base)));
                } else {
                    bg.setColor(Color.argb(blur ? 152 : 216, 248, 250, 249));
                }
                bg.setCornerRadius(radiusPx);
                bg.setStroke(
                    Math.max(1, strokePx),
                    dark ? Color.argb(56, 255, 255, 255) : Color.argb(156, 255, 255, 255)
                );
                return bg;
            }
            bg.setColor(surface(context));
            bg.setCornerRadius(radiusPx);
            bg.setStroke(Math.max(1, strokePx), border(context));
            return bg;
        }
    }

    // ==========================================
    // 区域选择器控件定义
    // ==========================================

    public interface RegionRunListener {
        void run(Rect region);
    }

    public interface RegionCancelListener {
        void cancel();
    }

    public interface RegionActionListener {
        void onAction(String action, Rect region);
        void onCancel();
    }

    public static class RegionPickerView extends View {
        public static final String ACTION_OCR = "ocr";
        public static final String ACTION_ASK_AI = "ask_ai";
        public static final String ACTION_TRANSLATE = "translate";
        public static final String ACTION_PIN = "pin";
        public static final String ACTION_RELAY = "relay";

        private static final int MODE_NONE = -1;
        private static final int MODE_TL = 0;
        private static final int MODE_TR = 1;
        private static final int MODE_BL = 2;
        private static final int MODE_BR = 3;
        private static final int MODE_LEFT = 4;
        private static final int MODE_TOP = 5;
        private static final int MODE_RIGHT = 6;
        private static final int MODE_BOTTOM = 7;
        private static final int MODE_MOVE = 8;
        private static final int MODE_DRAW_NEW = 9;

        private final Rect selection = new Rect();
        private final Rect ocrButton = new Rect();
        private final Rect askAiButton = new Rect();
        private final Rect translateButton = new Rect();
        private final Rect pinButton = new Rect();
        private final Rect relayButton = new Rect();
        private final Rect cancelButton = new Rect();
        private final Rect fullScreenChip = new Rect();

        private final Paint scrim = new Paint();
        private final Paint hairline = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint gridPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint bracketPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint buttonBg = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint primaryBg = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint buttonBorder = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint barBg = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint barBorder = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint textPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint hintPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint primaryTextPaint = new Paint(Paint.ANTI_ALIAS_FLAG);

        private RegionRunListener runListener;
        private RegionCancelListener cancelListener;
        private RegionActionListener actionListener;
        private boolean dragging;
        private int dragMode = MODE_NONE;
        private float downX;
        private float downY;
        private float lastTouchX;
        private float lastTouchY;
        private boolean movedDuringGesture;

        public RegionPickerView(Context context) {
            super(context);
            setFocusableInTouchMode(true);
            scrim.setColor(Color.argb(136, 0, 0, 0));

            hairline.setColor(Color.argb(180, 255, 255, 255));
            hairline.setStyle(Paint.Style.STROKE);
            hairline.setStrokeWidth(Math.max(1.5f, 1.1f * getResources().getDisplayMetrics().density));

            gridPaint.setColor(Color.argb(72, 255, 255, 255));
            gridPaint.setStyle(Paint.Style.STROKE);
            gridPaint.setStrokeWidth(1f);

            bracketPaint.setStyle(Paint.Style.STROKE);
            bracketPaint.setStrokeCap(Paint.Cap.ROUND);
            bracketPaint.setStrokeWidth(dp(3));

            buttonBorder.setStyle(Paint.Style.STROKE);
            buttonBorder.setStrokeWidth(1f);
            barBorder.setStyle(Paint.Style.STROKE);
            barBorder.setStrokeWidth(1f);

            textPaint.setTextSize(dp(12));
            textPaint.setTextAlign(Paint.Align.CENTER);
            hintPaint.setTextSize(dp(11));
            hintPaint.setTextAlign(Paint.Align.CENTER);
            primaryTextPaint.setTextSize(dp(12));
            primaryTextPaint.setTextAlign(Paint.Align.CENTER);
            primaryTextPaint.setFakeBoldText(true);
            paintButtonsForTheme();
        }

        public void initSelection(int left, int top, int right, int bottom) {
            selection.set(left, top, right, bottom);
            invalidate();
        }

        public void setDragging(boolean dragging) {
            this.dragging = dragging;
            if (dragging) {
                clearButtons();
            }
            invalidate();
        }

        private void clearButtons() {
            ocrButton.setEmpty();
            askAiButton.setEmpty();
            translateButton.setEmpty();
            pinButton.setEmpty();
            relayButton.setEmpty();
            cancelButton.setEmpty();
            fullScreenChip.setEmpty();
        }

        public void setListeners(RegionRunListener run, RegionCancelListener cancel) {
            this.runListener = run;
            this.cancelListener = cancel;
        }

        public void setActionListener(RegionActionListener listener) {
            this.actionListener = listener;
        }

        private void dispatchRegionAction(String action) {
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            if (actionListener != null) {
                actionListener.onAction(action, new Rect(selection));
                return;
            }
            if (ACTION_OCR.equals(action) && runListener != null) {
                runListener.run(new Rect(selection));
            }
        }

        private void dispatchCancel() {
            if (actionListener != null) {
                actionListener.onCancel();
            } else if (cancelListener != null) {
                cancelListener.cancel();
            }
        }

        @Override
        public boolean dispatchKeyEvent(KeyEvent event) {
            if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
                dispatchCancel();
                return true;
            }
            return super.dispatchKeyEvent(event);
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            float x = event.getX();
            float y = event.getY();
            int action = event.getActionMasked();
            int minBox = dp(44);

            if (action == MotionEvent.ACTION_DOWN) {
                int rx = Math.round(x);
                int ry = Math.round(y);
                if (askAiButton.contains(rx, ry)) {
                    dispatchRegionAction(ACTION_ASK_AI);
                    return true;
                }
                if (translateButton.contains(rx, ry)) {
                    dispatchRegionAction(ACTION_TRANSLATE);
                    return true;
                }
                if (ocrButton.contains(rx, ry)) {
                    dispatchRegionAction(ACTION_OCR);
                    return true;
                }
                if (pinButton.contains(rx, ry)) {
                    dispatchRegionAction(ACTION_PIN);
                    return true;
                }
                if (relayButton.contains(rx, ry)) {
                    dispatchRegionAction(ACTION_RELAY);
                    return true;
                }
                if (cancelButton.contains(rx, ry)) {
                    dispatchCancel();
                    return true;
                }
                if (fullScreenChip.contains(rx, ry)) {
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    selection.set(dp(8), dp(8), Math.max(dp(60), getWidth() - dp(8)), Math.max(dp(80), getHeight() - dp(8)));
                    invalidate();
                    return true;
                }

                downX = x;
                downY = y;
                lastTouchX = x;
                lastTouchY = y;
                movedDuringGesture = false;
                dragMode = detectHandleOrMode(x, y);
                return true;
            }

            if (action == MotionEvent.ACTION_MOVE) {
                float dx = x - lastTouchX;
                float dy = y - lastTouchY;
                lastTouchX = x;
                lastTouchY = y;
                if (Math.hypot(x - downX, y - downY) > dp(8)) {
                    movedDuringGesture = true;
                }

                int w = Math.max(1, getWidth());
                int h = Math.max(1, getHeight());
                int ix = clamp(Math.round(x), 0, w);
                int iy = clamp(Math.round(y), 0, h);

                switch (dragMode) {
                    case MODE_TL:
                        selection.left = Math.min(selection.right - minBox, ix);
                        selection.top = Math.min(selection.bottom - minBox, iy);
                        break;
                    case MODE_TR:
                        selection.right = Math.max(selection.left + minBox, ix);
                        selection.top = Math.min(selection.bottom - minBox, iy);
                        break;
                    case MODE_BL:
                        selection.left = Math.min(selection.right - minBox, ix);
                        selection.bottom = Math.max(selection.top + minBox, iy);
                        break;
                    case MODE_BR:
                        selection.right = Math.max(selection.left + minBox, ix);
                        selection.bottom = Math.max(selection.top + minBox, iy);
                        break;
                    case MODE_LEFT:
                        selection.left = Math.min(selection.right - minBox, ix);
                        break;
                    case MODE_RIGHT:
                        selection.right = Math.max(selection.left + minBox, ix);
                        break;
                    case MODE_TOP:
                        selection.top = Math.min(selection.bottom - minBox, iy);
                        break;
                    case MODE_BOTTOM:
                        selection.bottom = Math.max(selection.top + minBox, iy);
                        break;
                    case MODE_MOVE: {
                        int boxW = selection.width();
                        int boxH = selection.height();
                        int nl = clamp(selection.left + Math.round(dx), 0, Math.max(0, w - boxW));
                        int nt = clamp(selection.top + Math.round(dy), 0, Math.max(0, h - boxH));
                        selection.set(nl, nt, nl + boxW, nt + boxH);
                        break;
                    }
                    case MODE_DRAW_NEW:
                        if (movedDuringGesture) {
                            int ox = clamp(Math.round(downX), 0, w);
                            int oy = clamp(Math.round(downY), 0, h);
                            int l = Math.min(ox, ix);
                            int r = Math.max(ox, ix);
                            int t = Math.min(oy, iy);
                            int b = Math.max(oy, iy);
                            if (r - l >= dp(24) && b - t >= dp(24)) {
                                selection.set(l, t, r, b);
                            }
                        }
                        break;
                    default:
                        break;
                }
                invalidate();
                return true;
            }

            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                // 在选框外空白处轻点一下（未拖动重画）即优雅取消关闭
                if (action == MotionEvent.ACTION_UP && dragMode == MODE_DRAW_NEW && !movedDuringGesture) {
                    dispatchCancel();
                    return true;
                }
                dragMode = MODE_NONE;
                movedDuringGesture = false;
                invalidate();
                return true;
            }

            return super.onTouchEvent(event);
        }

        private int detectHandleOrMode(float x, float y) {
            int cornerR = dp(26);
            if (near(x, y, selection.left, selection.top, cornerR)) return MODE_TL;
            if (near(x, y, selection.right, selection.top, cornerR)) return MODE_TR;
            if (near(x, y, selection.left, selection.bottom, cornerR)) return MODE_BL;
            if (near(x, y, selection.right, selection.bottom, cornerR)) return MODE_BR;

            int edgeR = dp(20);
            if (Math.abs(x - selection.left) <= edgeR && y >= selection.top && y <= selection.bottom) return MODE_LEFT;
            if (Math.abs(x - selection.right) <= edgeR && y >= selection.top && y <= selection.bottom) return MODE_RIGHT;
            if (Math.abs(y - selection.top) <= edgeR && x >= selection.left && x <= selection.right) return MODE_TOP;
            if (Math.abs(y - selection.bottom) <= edgeR && x >= selection.left && x <= selection.right) return MODE_BOTTOM;

            if (selection.contains(Math.round(x), Math.round(y))) return MODE_MOVE;
            return MODE_DRAW_NEW;
        }

        private boolean near(float x, float y, int targetX, int targetY, int radius) {
            return Math.abs(x - targetX) <= radius && Math.abs(y - targetY) <= radius;
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            int w = getWidth();
            int h = getHeight();
            paintButtonsForTheme();

            boolean activeGesture = dragging || (dragMode != MODE_NONE && movedDuringGesture);
            scrim.setColor(activeGesture ? Color.argb(92, 0, 0, 0) : Color.argb(142, 0, 0, 0));

            // 1) 四围暗色蒙层
            canvas.drawRect(0, 0, w, selection.top, scrim);
            canvas.drawRect(0, selection.bottom, w, h, scrim);
            canvas.drawRect(0, selection.top, selection.left, selection.bottom, scrim);
            canvas.drawRect(selection.right, selection.top, w, selection.bottom, scrim);

            // 2) 拖动中显示三分构图辅助细线
            if (activeGesture && selection.width() > dp(60) && selection.height() > dp(60)) {
                float thirdW = selection.width() / 3f;
                float thirdH = selection.height() / 3f;
                canvas.drawLine(selection.left + thirdW, selection.top, selection.left + thirdW, selection.bottom, gridPaint);
                canvas.drawLine(selection.left + thirdW * 2f, selection.top, selection.left + thirdW * 2f, selection.bottom, gridPaint);
                canvas.drawLine(selection.left, selection.top + thirdH, selection.right, selection.top + thirdH, gridPaint);
                canvas.drawLine(selection.left, selection.top + thirdH * 2f, selection.right, selection.top + thirdH * 2f, gridPaint);
            }

            // 3) 选框细白边 + 翠绿 L 形现代角标 + 四边中点微调短柄
            canvas.drawRect(selection, hairline);
            int arm = Math.min(dp(18), Math.min(selection.width(), selection.height()) / 3);
            drawCornerBracket(canvas, selection.left, selection.top, arm, arm);
            drawCornerBracket(canvas, selection.right, selection.top, -arm, arm);
            drawCornerBracket(canvas, selection.left, selection.bottom, arm, -arm);
            drawCornerBracket(canvas, selection.right, selection.bottom, -arm, -arm);

            int midArm = Math.min(dp(10), Math.min(selection.width(), selection.height()) / 5);
            int cx = selection.centerX();
            int cy = selection.centerY();
            canvas.drawLine(cx - midArm, selection.top, cx + midArm, selection.top, bracketPaint);
            canvas.drawLine(cx - midArm, selection.bottom, cx + midArm, selection.bottom, bracketPaint);
            canvas.drawLine(selection.left, cy - midArm, selection.left, cy + midArm, bracketPaint);
            canvas.drawLine(selection.right, cy - midArm, selection.right, cy + midArm, bracketPaint);

            if (dragging) return;

            // 4) 顶部轻提示胶囊 + 一键「全屏」快捷按钮
            int topPillY = dp(16);
            int hintW = dp(204);
            int fullW = dp(52);
            int topTotal = hintW + dp(6) + fullW;
            int topStartX = (w - topTotal) / 2;
            Rect hintRect = new Rect(topStartX, topPillY, topStartX + hintW, topPillY + dp(28));
            fullScreenChip.set(hintRect.right + dp(6), topPillY, hintRect.right + dp(6) + fullW, topPillY + dp(28));
            if (!Rect.intersects(selection, new Rect(topStartX, topPillY, fullScreenChip.right, topPillY + dp(32)))) {
                canvas.drawRoundRect(hintRect.left, hintRect.top, hintRect.right, hintRect.bottom, dp(14), dp(14), barBg);
                canvas.drawRoundRect(hintRect.left, hintRect.top, hintRect.right, hintRect.bottom, dp(14), dp(14), barBorder);
                int hb = hintRect.centerY() + Math.round(hintPaint.getTextSize() / 3);
                canvas.drawText("拖动边角调整 · 空白滑动重画 · 轻点取消", hintRect.centerX(), hb, hintPaint);
                drawBtn(canvas, fullScreenChip, "全屏");
            } else {
                fullScreenChip.setEmpty();
            }

            // 5) 底部/顶部自适应 6 动作毛玻璃工具坞：✦ 问AI | 译 贴译 | T 炸词 | 贴图 | 传电脑 | ✕
            int btnH = dp(34);
            int gap = dp(5);
            int padH = dp(7);
            int padV = dp(6);
            int[] widths = new int[] { dp(60), dp(54), dp(52), dp(44), dp(52), dp(34) };
            int totalW = gap * (widths.length - 1);
            for (int bw : widths) totalW += bw;

            int bottomY = selection.bottom + dp(14);
            if (bottomY + btnH + padV > h - dp(18)) {
                bottomY = selection.top - btnH - dp(14);
            }
            if (bottomY - padV < dp(48)) {
                bottomY = Math.max(dp(48), h - btnH - dp(24));
            }
            int startX = clamp(selection.centerX() - totalW / 2, dp(10) + padH, Math.max(dp(10) + padH, w - totalW - dp(10) - padH));

            int cursor = startX;
            askAiButton.set(cursor, bottomY, cursor + widths[0], bottomY + btnH);
            cursor += widths[0] + gap;
            translateButton.set(cursor, bottomY, cursor + widths[1], bottomY + btnH);
            cursor += widths[1] + gap;
            ocrButton.set(cursor, bottomY, cursor + widths[2], bottomY + btnH);
            cursor += widths[2] + gap;
            pinButton.set(cursor, bottomY, cursor + widths[3], bottomY + btnH);
            cursor += widths[3] + gap;
            relayButton.set(cursor, bottomY, cursor + widths[4], bottomY + btnH);
            cursor += widths[4] + gap;
            cancelButton.set(cursor, bottomY, cursor + widths[5], bottomY + btnH);

            float barLeft = startX - padH;
            float barTop = bottomY - padV;
            float barRight = startX + totalW + padH;
            float barBottom = bottomY + btnH + padV;
            canvas.drawRoundRect(barLeft, barTop, barRight, barBottom, dp(16), dp(16), barBg);
            canvas.drawRoundRect(barLeft, barTop, barRight, barBottom, dp(16), dp(16), barBorder);

            drawPrimaryBtn(canvas, askAiButton, "✦ 问AI");
            drawBtn(canvas, translateButton, "译 贴译");
            drawBtn(canvas, ocrButton, "T 炸词");
            drawBtn(canvas, pinButton, "贴图");
            drawBtn(canvas, relayButton, "传电脑");
            drawBtn(canvas, cancelButton, "✕");
        }

        private void drawCornerBracket(Canvas canvas, float x, float y, float dx, float dy) {
            canvas.drawLine(x, y, x + dx, y, bracketPaint);
            canvas.drawLine(x, y, x, y + dy, bracketPaint);
        }

        private void paintButtonsForTheme() {
            boolean dark = OverlayTheme.dark(getContext());
            bracketPaint.setColor(OverlayTheme.brandBright(getContext()));
            barBg.setColor(dark ? Color.argb(232, 20, 23, 22) : Color.argb(238, 250, 252, 251));
            barBorder.setColor(dark ? Color.argb(58, 255, 255, 255) : Color.argb(150, 220, 224, 222));
            buttonBg.setColor(dark ? Color.argb(54, 255, 255, 255) : Color.argb(175, 236, 240, 238));
            primaryBg.setColor(OverlayTheme.brand(getContext()));
            primaryTextPaint.setColor(OverlayTheme.onBrand(getContext()));
            textPaint.setColor(OverlayTheme.sidebarForeground(getContext()));
            hintPaint.setColor(OverlayTheme.sidebarMutedForeground(getContext()));
            buttonBorder.setColor(OverlayTheme.border(getContext()));
        }

        private void drawPrimaryBtn(Canvas canvas, Rect r, String title) {
            canvas.drawRoundRect(r.left, r.top, r.right, r.bottom, dp(11), dp(11), primaryBg);
            int baseline = r.centerY() + Math.round(primaryTextPaint.getTextSize() / 3);
            canvas.drawText(title, r.centerX(), baseline, primaryTextPaint);
        }

        private void drawBtn(Canvas canvas, Rect r, String title) {
            canvas.drawRoundRect(r.left, r.top, r.right, r.bottom, dp(11), dp(11), buttonBg);
            canvas.drawRoundRect(r.left, r.top, r.right, r.bottom, dp(11), dp(11), buttonBorder);
            int baseline = r.centerY() + Math.round(textPaint.getTextSize() / 3);
            canvas.drawText(title, r.centerX(), baseline, textPaint);
        }

        private int dp(int v) {
            return Math.round(v * getResources().getDisplayMetrics().density);
        }
    }

    private static final class SidebarAppItem {
        final String packageName;
        final String label;
        final Drawable icon;
        final Intent launch;
        final int priority;

        SidebarAppItem(String packageName, String label, Drawable icon, Intent launch, int priority) {
            this.packageName = packageName == null ? "" : packageName;
            this.label = label;
            this.icon = icon;
            this.launch = launch;
            this.priority = priority;
        }
    }

    private static final class FloatingOrbView extends View {
        static final int STATE_IDLE = 0;
        static final int STATE_PRESSED = 1;
        static final int STATE_AIMING = 2;
        static final int STATE_MOVING = 3;

        private final Paint haloPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint shellFillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint outerHairlinePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint specularRimPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint midRingPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint corePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint notifyRipplePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint unreadGlowPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint unreadDotPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint unreadStrokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint thinkingArcPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint moveCrossPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF thinkingArcRect = new RectF();

        private int orbState = STATE_IDLE;
        private boolean edgeSnap;
        private boolean hasUnread;
        private boolean thinking;
        private boolean coreRobotMode;
        private AstmoraCoreMood liveMood = AstmoraCoreMood.Standby;
        private float liveRms;
        private long coreStartedAtMs = android.os.SystemClock.uptimeMillis();
        private float thinkingAngle;
        private float unreadPulse;
        private float notifyPulse;
        private float accentProgress;
        private ValueAnimator accentAnimator;
        private ValueAnimator notifyPulseAnimator;
        private long thinkingStartedAt;
        private static final long THINKING_FRAME_MS = 48L;
        private static final long CORE_FRAME_MS = 75L;
        private static final long THINKING_MAX_DURATION_MS = 5 * 60 * 1000L;
        private final Runnable coreTickRunnable = new Runnable() {
            @Override
            public void run() {
                if (!shouldAnimateCore()) return;
                invalidate();
                postDelayed(this, CORE_FRAME_MS);
            }
        };

        private boolean shouldAnimateCore() {
            if (!coreRobotMode || !isAttachedToWindow() || getVisibility() != VISIBLE) return false;
            boolean activeVisual = thinking
                || hasUnread
                || liveRms > 0.01f
                || (liveMood != AstmoraCoreMood.Standby && liveMood != AstmoraCoreMood.Drive);
            if (!activeVisual) return false;
            android.os.PowerManager pm =
                (android.os.PowerManager) getContext().getSystemService(Context.POWER_SERVICE);
            return pm == null || pm.isInteractive();
        }

        private void syncCoreTick() {
            removeCallbacks(coreTickRunnable);
            if (shouldAnimateCore()) {
                post(coreTickRunnable);
            }
        }
        private final Runnable thinkingTickRunnable = new Runnable() {
            @Override
            public void run() {
                if (!thinking || !isAttachedToWindow()) return;
                long now = android.os.SystemClock.uptimeMillis();
                if (now - thinkingStartedAt > THINKING_MAX_DURATION_MS) {
                    thinking = false;
                    invalidate();
                    return;
                }
                thinkingAngle = ((now - thinkingStartedAt) % 1400L) * (360f / 1400f);
                invalidate();
                postDelayed(this, THINKING_FRAME_MS);
            }
        };

        private int cachedW = -1;
        private int cachedH = -1;
        private boolean cachedDark;
        private float cachedAccent = -1f;

        FloatingOrbView(Context context) {
            super(context);
            coreRobotMode = OverlayPreferences.isCoreRobotEnabled(context);
            haloPaint.setStyle(Paint.Style.FILL);
            shellFillPaint.setStyle(Paint.Style.FILL);
            outerHairlinePaint.setStyle(Paint.Style.STROKE);
            specularRimPaint.setStyle(Paint.Style.STROKE);
            midRingPaint.setStyle(Paint.Style.STROKE);
            corePaint.setStyle(Paint.Style.FILL);
            notifyRipplePaint.setStyle(Paint.Style.STROKE);
            unreadGlowPaint.setStyle(Paint.Style.FILL);
            unreadDotPaint.setStyle(Paint.Style.FILL);
            unreadStrokePaint.setStyle(Paint.Style.STROKE);
            thinkingArcPaint.setStyle(Paint.Style.STROKE);
            thinkingArcPaint.setStrokeCap(Paint.Cap.ROUND);
            moveCrossPaint.setStyle(Paint.Style.STROKE);
            moveCrossPaint.setStrokeCap(Paint.Cap.ROUND);
        }

        void setThinking(boolean active) {
            if (active) {
                thinkingStartedAt = android.os.SystemClock.uptimeMillis();
                if (thinking) return;
                thinking = true;
                removeCallbacks(thinkingTickRunnable);
                if (isAttachedToWindow()) {
                    post(thinkingTickRunnable);
                }
                syncCoreTick();
            } else {
                if (!thinking) return;
                thinking = false;
                removeCallbacks(thinkingTickRunnable);
                syncCoreTick();
                invalidate();
            }
        }

        void refreshCoreStyle() {
            boolean next = OverlayPreferences.isCoreRobotEnabled(getContext());
            coreRobotMode = next;
            coreStartedAtMs = android.os.SystemClock.uptimeMillis();
            syncCoreTick();
            invalidate();
        }

        void setLiveMood(AstmoraCoreMood mood, float rms) {
            if (mood != null) liveMood = mood;
            liveRms = Math.max(0f, Math.min(1f, rms));
            if (coreRobotMode) {
                syncCoreTick();
                invalidate();
            }
        }

        @Override
        protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            if (thinking) {
                removeCallbacks(thinkingTickRunnable);
                post(thinkingTickRunnable);
            }
            coreStartedAtMs = android.os.SystemClock.uptimeMillis();
            syncCoreTick();
        }

        @Override
        protected void onVisibilityChanged(View changedView, int visibility) {
            super.onVisibilityChanged(changedView, visibility);
            syncCoreTick();
        }

        @Override
        protected void onDetachedFromWindow() {
            removeCallbacks(thinkingTickRunnable);
            removeCallbacks(coreTickRunnable);
            super.onDetachedFromWindow();
        }

        void setUnreadState(boolean unread, float pulse) {
            this.hasUnread = unread;
            this.unreadPulse = pulse;
            syncCoreTick();
            invalidate();
        }

        void triggerNotificationPulse() {
            if (notifyPulseAnimator != null) notifyPulseAnimator.cancel();
            notifyPulseAnimator = ValueAnimator.ofFloat(1f, 0f);
            notifyPulseAnimator.setDuration(680L);
            notifyPulseAnimator.setInterpolator(new DecelerateInterpolator(1.3f));
            notifyPulseAnimator.addUpdateListener(anim -> {
                notifyPulse = (Float) anim.getAnimatedValue();
                invalidate();
            });
            notifyPulseAnimator.start();
        }

        void setOrbState(int nextState) {
            if (orbState == nextState) return;
            orbState = nextState;
            animateOrbVisual();
        }

        void setEdgeSnapPreview(boolean snap) {
            if (edgeSnap == snap) return;
            edgeSnap = snap;
            animateOrbVisual();
        }

        private void animateOrbVisual() {
            float targetAccent;
            float targetScaleX = 1.0f;
            float targetScaleY = 1.0f;
            long scaleDuration = 190L;
            DecelerateInterpolator decelerate = new DecelerateInterpolator();
            switch (orbState) {
                case STATE_PRESSED:
                    targetAccent = 0.35f;
                    targetScaleX = 0.92f;
                    targetScaleY = 0.92f;
                    scaleDuration = 110L;
                    break;
                case STATE_AIMING:
                    targetAccent = 0.6f;
                    targetScaleX = 0.84f;
                    targetScaleY = 0.84f;
                    scaleDuration = 140L;
                    break;
                case STATE_MOVING:
                    targetAccent = 1.0f;
                    targetScaleX = edgeSnap ? 0.78f : 1.07f;
                    targetScaleY = edgeSnap ? 1.08f : 1.07f;
                    scaleDuration = 150L;
                    break;
                default:
                    targetAccent = edgeSnap ? 1.0f : 0f;
                    break;
            }

            if (accentAnimator != null) accentAnimator.cancel();
            accentAnimator = ValueAnimator.ofFloat(accentProgress, targetAccent);
            accentAnimator.setDuration(150L);
            accentAnimator.setInterpolator(decelerate);
            accentAnimator.addUpdateListener(anim -> {
                accentProgress = (Float) anim.getAnimatedValue();
                invalidate();
            });
            accentAnimator.start();

            if (getWidth() > 0 && getHeight() > 0) {
                setPivotX(getWidth() * 0.5f);
                setPivotY(getHeight() * 0.5f);
            }
            animate().cancel();
            animate()
                .scaleX(targetScaleX)
                .scaleY(targetScaleY)
                .setDuration(scaleDuration)
                .setInterpolator(
                    orbState == STATE_IDLE ? new OvershootInterpolator(1.5f) : decelerate
                )
                .start();
        }

        @Override
        protected void onSizeChanged(int w, int h, int oldw, int oldh) {
            super.onSizeChanged(w, h, oldw, oldh);
            setPivotX(w * 0.5f);
            setPivotY(h * 0.5f);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            int w = getWidth();
            int h = getHeight();
            if (w <= 0 || h <= 0) return;

            float d = getResources().getDisplayMetrics().density;
            float cx = w * 0.5f;
            float cy = h * 0.5f;
            if (coreRobotMode) {
                boolean animateCore = shouldAnimateCore();
                long elapsed = animateCore
                    ? (android.os.SystemClock.uptimeMillis() - coreStartedAtMs) % 3600L
                    : 0L;
                float phase = animateCore ? (elapsed / 3600f) * (float) (2.0 * Math.PI) : 0f;
                boolean blink = animateCore && phase >= 5.88f && phase <= 6.12f;
                AstmoraCoreMood effectiveMood = liveMood;
                if (thinking && (effectiveMood == AstmoraCoreMood.Standby || effectiveMood == AstmoraCoreMood.Drive)) {
                    effectiveMood = AstmoraCoreMood.Thinking;
                }
                AstmoraCoreCanvasDrawer.drawMiniLivingRobot(
                    getContext(),
                    canvas,
                    w,
                    h,
                    d,
                    effectiveMood,
                    phase,
                    blink,
                    liveRms,
                    orbState == STATE_PRESSED,
                    hasUnread
                );
                if (orbState == STATE_MOVING) {
                    moveCrossPaint.setStrokeWidth(1.5f * d);
                    moveCrossPaint.setColor(Color.argb(230, 255, 255, 255));
                    float innerTick = Math.min(w, h) * 0.36f;
                    float outerTick = Math.min(w, h) * 0.47f;
                    canvas.drawLine(cx, cy - outerTick, cx, cy - innerTick, moveCrossPaint);
                    canvas.drawLine(cx, cy + innerTick, cx, cy + outerTick, moveCrossPaint);
                    canvas.drawLine(cx - outerTick, cy, cx - innerTick, cy, moveCrossPaint);
                    canvas.drawLine(cx + innerTick, cy, cx + outerTick, cy, moveCrossPaint);
                }
                return;
            }
            float rHalo = 21.0f * d;
            float rOuter = 19.2f * d;
            float rMid = 12.0f * d;
            float rCore = 6.4f * d;
            boolean dark = OverlayTheme.dark(getContext());

            if (cachedW != w || cachedH != h || cachedDark != dark) {
                cachedW = w;
                cachedH = h;
                cachedDark = dark;

                haloPaint.setShader(new RadialGradient(
                    cx, cy, rHalo,
                    new int[] {
                        Color.argb(26, 0, 0, 0),
                        Color.argb(18, 0, 0, 0),
                        Color.argb(0, 0, 0, 0)
                    },
                    new float[] {0f, rOuter / rHalo, 1f},
                    Shader.TileMode.CLAMP
                ));

                shellFillPaint.setShader(new RadialGradient(
                    cx, cy, rOuter,
                    dark ? Color.argb(66, 36, 44, 42) : Color.argb(58, 54, 64, 60),
                    dark ? Color.argb(114, 20, 25, 24) : Color.argb(104, 34, 42, 39),
                    Shader.TileMode.CLAMP
                ));

                specularRimPaint.setShader(new LinearGradient(
                    cx - rOuter * 0.72f, cy - rOuter * 0.72f,
                    cx + rOuter * 0.72f, cy + rOuter * 0.72f,
                    Color.argb(156, 255, 255, 255),
                    Color.argb(38, 255, 255, 255),
                    Shader.TileMode.CLAMP
                ));
                cachedAccent = -1f;
            }

            if (Math.abs(cachedAccent - accentProgress) > 0.004f) {
                cachedAccent = accentProgress;
                int accent = OverlayTheme.brandBright(getContext());
                int luminousCenter = blendColor(
                    Color.argb(220, 255, 255, 255),
                    Color.argb(238, Math.min(255, Color.red(accent) + 55), Math.min(255, Color.green(accent) + 45), Math.min(255, Color.blue(accent) + 55)),
                    accentProgress
                );
                int luminousEdge = blendColor(
                    Color.argb(135, 255, 255, 255),
                    Color.argb(150, Color.red(accent), Color.green(accent), Color.blue(accent)),
                    accentProgress
                );
                corePaint.setShader(new RadialGradient(
                    cx - 1.2f * d, cy - 1.2f * d, rCore,
                    luminousCenter,
                    luminousEdge,
                    Shader.TileMode.CLAMP
                ));
            }

            // 1. Soft outer ambient halo
            canvas.drawCircle(cx, cy, rHalo, haloPaint);

            // 2. Outer frosted smoked-glass shell + hairline + diagonal specular rim
            canvas.drawCircle(cx, cy, rOuter, shellFillPaint);
            outerHairlinePaint.setStrokeWidth(0.6f * d);
            outerHairlinePaint.setColor(Color.argb(40, 10, 14, 13));
            canvas.drawCircle(cx, cy, rOuter, outerHairlinePaint);
            specularRimPaint.setStrokeWidth(1.0f * d);
            canvas.drawCircle(cx, cy, rOuter - 0.5f * d, specularRimPaint);

            // 3. Middle concentric ring
            int accent = OverlayTheme.brandBright(getContext());
            midRingPaint.setStrokeWidth(1.0f * d);
            float effectiveAccent = Math.max(accentProgress, hasUnread ? 0.45f : 0f);
            midRingPaint.setColor(blendColor(
                Color.argb(72, 255, 255, 255),
                Color.argb(210, Color.red(accent), Color.green(accent), Color.blue(accent)),
                effectiveAccent
            ));
            canvas.drawCircle(cx, cy, rMid, midRingPaint);

            // 4. Inner luminous pearl / jade core
            canvas.drawCircle(cx, cy, rCore, corePaint);

            // 4a. Directional 4-way move ticks when in Move Mode
            if (orbState == STATE_MOVING) {
                moveCrossPaint.setStrokeWidth(1.5f * d);
                moveCrossPaint.setColor(Color.argb(230, 255, 255, 255));
                float innerTick = rCore + 2.0f * d;
                float outerTick = rMid + 2.2f * d;
                canvas.drawLine(cx, cy - outerTick, cx, cy - innerTick, moveCrossPaint);
                canvas.drawLine(cx, cy + innerTick, cx, cy + outerTick, moveCrossPaint);
                canvas.drawLine(cx - outerTick, cy, cx - innerTick, cy, moveCrossPaint);
                canvas.drawLine(cx + innerTick, cy, cx + outerTick, cy, moveCrossPaint);
            }

            // 4b. Ambient AI thinking rotating arc
            if (thinking) {
                thinkingArcPaint.setStrokeWidth(2.0f * d);
                thinkingArcPaint.setColor(accent);
                float arcR = rMid + 2.4f * d;
                thinkingArcRect.set(cx - arcR, cy - arcR, cx + arcR, cy + arcR);
                canvas.drawArc(thinkingArcRect, thinkingAngle, 110f, false, thinkingArcPaint);
            }

            // 5. Notification arrival pulse ring
            if (notifyPulse > 0.01f) {
                float rippleR = rMid + (rOuter + 2.5f * d - rMid) * (1f - notifyPulse);
                notifyRipplePaint.setStrokeWidth(1.6f * d);
                notifyRipplePaint.setColor(Color.argb(
                    Math.round(215 * notifyPulse),
                    Color.red(accent),
                    Color.green(accent),
                    Color.blue(accent)
                ));
                canvas.drawCircle(cx, cy, rippleR, notifyRipplePaint);
            }

            // 6. Unread breathing glow dot on upper-right rim
            if (hasUnread) {
                float dotCx = cx + 13.4f * d;
                float dotCy = cy - 13.4f * d;
                float glowAlpha = 0.58f + 0.42f * unreadPulse;
                unreadGlowPaint.setColor(Color.argb(
                    Math.round(92 * glowAlpha),
                    Color.red(accent),
                    Color.green(accent),
                    Color.blue(accent)
                ));
                canvas.drawCircle(dotCx, dotCy, (5.2f + 1.6f * unreadPulse) * d, unreadGlowPaint);

                unreadDotPaint.setColor(accent);
                canvas.drawCircle(dotCx, dotCy, 3.2f * d, unreadDotPaint);

                unreadStrokePaint.setStrokeWidth(1.1f * d);
                unreadStrokePaint.setColor(dark ? Color.argb(220, 20, 24, 23) : Color.argb(235, 255, 255, 255));
                canvas.drawCircle(dotCx, dotCy, 3.2f * d, unreadStrokePaint);
            }
        }

        private static int blendColor(int from, int to, float ratio) {
            float t = Math.max(0f, Math.min(1f, ratio));
            int a = Math.round(Color.alpha(from) + (Color.alpha(to) - Color.alpha(from)) * t);
            int r = Math.round(Color.red(from) + (Color.red(to) - Color.red(from)) * t);
            int g = Math.round(Color.green(from) + (Color.green(to) - Color.green(from)) * t);
            int b = Math.round(Color.blue(from) + (Color.blue(to) - Color.blue(from)) * t);
            return Color.argb(a, r, g, b);
        }
    }

    public static final class OverlayNotification {
        final String sourceKey;
        final String packageName;
        final String appName;
        final String title;
        final String message;
        final Drawable icon;
        final PendingIntent contentIntent;
        final PendingIntent replyActionIntent;
        final RemoteInput replyRemoteInput;
        final String replyAgent;
        final String replySession;
        final boolean internal;

        OverlayNotification(
            String sourceKey,
            String packageName,
            String appName,
            String title,
            String message,
            Drawable icon,
            PendingIntent contentIntent,
            String replyAgent,
            String replySession,
            boolean internal
        ) {
            this(sourceKey, packageName, appName, title, message, icon, contentIntent, null, null, replyAgent, replySession, internal);
        }

        OverlayNotification(
            String sourceKey,
            String packageName,
            String appName,
            String title,
            String message,
            Drawable icon,
            PendingIntent contentIntent,
            PendingIntent replyActionIntent,
            RemoteInput replyRemoteInput,
            String replyAgent,
            String replySession,
            boolean internal
        ) {
            this.sourceKey = sourceKey == null ? "" : sourceKey;
            this.packageName = packageName == null ? "" : packageName;
            this.appName = appName == null ? "" : appName;
            this.title = title == null ? "" : title;
            this.message = message == null ? "" : message;
            this.icon = icon;
            this.contentIntent = contentIntent;
            this.replyActionIntent = replyActionIntent;
            this.replyRemoteInput = replyRemoteInput;
            this.replyAgent = replyAgent == null ? "" : replyAgent;
            this.replySession = replySession == null ? "" : replySession;
            this.internal = internal;
        }

        public boolean canDirectReply() {
            return replyActionIntent != null && replyRemoteInput != null;
        }
    }

    private static final class CapsuleHostLayout extends FrameLayout {
        interface InteractionListener {
            void onTap();

            void onSwipeDismiss(float outwardVelocity);

            boolean isClosing();
        }

        private final boolean fromLeft;
        private final int touchSlopPx;
        private final int resistMaxPx;
        private final int velocitySlopPx;
        private final InteractionListener listener;
        private float downRawX;
        private float downRawY;
        private float swipeStartRawX;
        private boolean swiping;
        private VelocityTracker tracker;

        CapsuleHostLayout(
            Context context,
            boolean fromLeft,
            int touchSlopPx,
            int resistMaxPx,
            int velocitySlopPx,
            InteractionListener listener
        ) {
            super(context);
            this.fromLeft = fromLeft;
            this.touchSlopPx = touchSlopPx;
            this.resistMaxPx = resistMaxPx;
            this.velocitySlopPx = velocitySlopPx;
            this.listener = listener;
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent ev) {
            return true;
        }

        @Override
        public boolean onTouchEvent(MotionEvent ev) {
            if (listener.isClosing()) return true;
            int action = ev.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) {
                resetTracker(ev);
                downRawX = ev.getRawX();
                downRawY = ev.getRawY();
                swiping = false;
                View child = getChildAt(0);
                if (child != null) {
                    child.animate().scaleX(0.97f).scaleY(0.97f).setDuration(90L).start();
                }
                return true;
            }
            if (action == MotionEvent.ACTION_MOVE) {
                if (tracker == null) tracker = VelocityTracker.obtain();
                tracker.addMovement(ev);
                float dx = ev.getRawX() - downRawX;
                float dy = ev.getRawY() - downRawY;
                if (!swiping && (Math.abs(dx) > touchSlopPx || -dy > touchSlopPx * 1.4f)) {
                    swiping = true;
                    swipeStartRawX = ev.getRawX();
                    View child = getChildAt(0);
                    if (child != null) child.animate().cancel();
                }
                if (swiping) {
                    applyDragVisuals(ev.getRawX() - swipeStartRawX, dy);
                }
                return true;
            }
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                float vx = 0f;
                float vy = 0f;
                if (tracker != null) {
                    tracker.computeCurrentVelocity(1000);
                    vx = tracker.getXVelocity();
                    vy = tracker.getYVelocity();
                    recycleTracker();
                }
                float dx = ev.getRawX() - downRawX;
                float dy = ev.getRawY() - downRawY;
                if (!swiping) {
                    if (action == MotionEvent.ACTION_UP && Math.hypot(dx, dy) <= touchSlopPx * 1.4f) {
                        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                        listener.onTap();
                    } else {
                        springBack();
                    }
                    return true;
                }
                float outward = (fromLeft ? -1f : 1f) * (ev.getRawX() - swipeStartRawX);
                float outwardVel = fromLeft ? -vx : vx;
                int width = Math.max(1, getWidth());
                boolean dismissHorizontal = outward > width * 0.28f
                    || (outward > resistMaxPx && outwardVel > velocitySlopPx);
                boolean dismissUpward = dy < -resistMaxPx * 1.6f
                    || (dy < -resistMaxPx && vy < -velocitySlopPx);
                swiping = false;
                if (action == MotionEvent.ACTION_UP && (dismissHorizontal || dismissUpward)) {
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    listener.onSwipeDismiss(Math.max(outwardVel, Math.abs(vy)));
                } else {
                    springBack();
                }
                return true;
            }
            return super.onTouchEvent(ev);
        }

        private void applyDragVisuals(float rawDeltaX, float rawDeltaY) {
            View child = getChildAt(0);
            if (child == null) return;
            float outward = fromLeft ? -rawDeltaX : rawDeltaX;
            float width = Math.max(1f, (float) getWidth());
            if (outward >= 0f) {
                float tx = fromLeft ? -outward : outward;
                float progress = Math.min(1f, outward / width);
                child.setTranslationX(tx);
                child.setAlpha(1f - 0.55f * progress);
            } else {
                float resist = Math.min(resistMaxPx, -outward * 0.14f);
                child.setTranslationX(fromLeft ? resist : -resist);
                child.setAlpha(1f);
            }
            if (rawDeltaY < 0f) {
                float ty = Math.max(-resistMaxPx * 1.5f, rawDeltaY * 0.35f);
                child.setTranslationY(ty);
            } else {
                child.setTranslationY(0f);
            }
        }

        private void springBack() {
            View child = getChildAt(0);
            if (child == null) return;
            child.animate().cancel();
            child.animate()
                .translationX(0f)
                .translationY(0f)
                .scaleX(1f)
                .scaleY(1f)
                .alpha(1f)
                .setDuration(210L)
                .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f))
                .start();
        }

        private void resetTracker(MotionEvent ev) {
            if (tracker == null) {
                tracker = VelocityTracker.obtain();
            } else {
                tracker.clear();
            }
            tracker.addMovement(ev);
        }

        private void recycleTracker() {
            if (tracker != null) {
                tracker.recycle();
                tracker = null;
            }
        }

        @Override
        protected void onDetachedFromWindow() {
            recycleTracker();
            super.onDetachedFromWindow();
        }
    }
}
