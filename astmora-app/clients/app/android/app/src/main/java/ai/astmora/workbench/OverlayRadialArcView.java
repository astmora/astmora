package ai.astmora.workbench;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.animation.ValueAnimator;
import android.content.Context;
import android.content.Intent;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.text.TextPaint;
import android.text.TextUtils;
import android.view.HapticFeedbackConstants;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.animation.DecelerateInterpolator;
import android.view.animation.OvershootInterpolator;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * 双层同心半弧应用与 AI 副驾驶星环（替代原边缘侧边条 + 矩形侧边栏）：
 * - 外圈半弧（6 槽可视 + 弧形转盘滑动翻遍全部应用 + 长按置顶 + 小窗直开）
 * - 内圈半弧（5 枚高频动作：轻聊 / 识屏 / 框选 / 翻译 / 移动悬浮球）
 * - 中心星核（长按滑选一笔直达；松手驻留后点击进工作台）
 */
public final class OverlayRadialArcView extends View {
    public static final int VISIBLE_OUTER_SLOTS = 6;
    public static final int INNER_SLOT_COUNT = 5;
    public static final float OUTER_SPAN_DEG = 145f;
    public static final float INNER_SPAN_DEG = 132f;

    public static final int ZONE_NONE = 0;
    public static final int ZONE_CENTER = 1;
    public static final int ZONE_INNER = 2;
    public static final int ZONE_OUTER = 3;

    public static final String COPILOT_QUICK_ASK = "quick_ask";
    public static final String COPILOT_SCREEN_INSPECT = "screen_inspect";
    public static final String COPILOT_REGION_CROP = "region_crop";
    public static final String COPILOT_TRANSLATE = "translate";
    public static final String COPILOT_MOVE_BALL = "move_ball";

    public static final class ArcAppEntry {
        public final String packageName;
        public final String label;
        public final Drawable icon;
        public final Intent launchIntent;
        public boolean pinned;

        public ArcAppEntry(
            String packageName,
            String label,
            Drawable icon,
            Intent launchIntent,
            boolean pinned
        ) {
            this.packageName = packageName == null ? "" : packageName;
            this.label = label == null ? "" : label;
            this.icon = icon;
            this.launchIntent = launchIntent;
            this.pinned = pinned;
        }
    }

    public interface Listener {
        void onLaunchApp(ArcAppEntry entry);

        boolean onTogglePinApp(ArcAppEntry entry);

        void onTriggerCopilot(String actionId);

        void onOneStrokePromoteToBallDrag(float rawX, float rawY);

        void onTapCenterHub();

        void onTapQuickPill();

        void onCenterDragMove(float rawX, float rawY);

        void onCenterDragEnd(float rawX, float rawY);

        void onRequestDismiss();
    }

    private static final String[] INNER_IDS = new String[] {
        COPILOT_QUICK_ASK,
        COPILOT_SCREEN_INSPECT,
        COPILOT_REGION_CROP,
        COPILOT_TRANSLATE,
        COPILOT_MOVE_BALL
    };
    private static final String[] INNER_GLYPHS = new String[] { "✦", "◎", "⛶", "译", "✥" };
    private static final String[] INNER_TITLES = new String[] {
        "✦ AI 轻聊",
        "◎ 看当前屏",
        "⛶ 区域框选",
        "译 全屏翻译",
        "✥ 移动悬浮球"
    };

    private final float density;
    private final Listener listener;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());

    private final List<ArcAppEntry> apps = new ArrayList<>();
    private boolean openLeft;
    private float hubX;
    private float hubY;
    private int statusBarOffsetPx;
    private boolean oneStrokeMode;
    private boolean closing;
    private String quickPillLabel = "";

    private float openProgress;
    private ValueAnimator openAnimator;
    private ValueAnimator snapAnimator;

    // Rotary scroll offset in app slots: 0 .. max(0, apps.size() - VISIBLE_OUTER_SLOTS)
    private float scrollSlotOffset;
    private int lastDetentSlot = 0;

    // Hover / selection state
    private int hoveredZone = ZONE_NONE;
    private int hoveredIndex = -1;

    // Stay-open touch interaction state
    private static final int TOUCH_IDLE = 0;
    private static final int TOUCH_CENTER_CANDIDATE = 1;
    private static final int TOUCH_CENTER_DRAGGING_BALL = 2;
    private static final int TOUCH_OUTER_TAP_OR_SCROLL = 3;
    private static final int TOUCH_OUTER_SCROLLING = 4;
    private static final int TOUCH_INNER_TAP = 5;
    private static final int TOUCH_QUICK_PILL = 6;
    private static final int TOUCH_OUTSIDE = 7;

    private int touchMode = TOUCH_IDLE;
    private float downX;
    private float downY;
    private float downRawX;
    private float downRawY;
    private float scrollStartAngleDeg;
    private float scrollStartSlotOffset;
    private float lastOneStrokeRawX;
    private float lastOneStrokeRawY;
    private boolean oneStrokeMoveDwellScheduled;
    private boolean longPressConsumed;
    private final Runnable outerLongPressRunnable = this::triggerOuterPinLongPress;
    private final Runnable oneStrokeMoveDwellRunnable = this::triggerOneStrokeMoveDwell;

    // Paints
    private final Paint backdropPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint outerTrackPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint outerTrackBorderPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint innerTrackPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint slotFillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint slotStrokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hoverGlowPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hubFillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hubRingPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint pinDotPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint scrollRailPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint scrollThumbPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint badgeBgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint badgeBorderPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final TextPaint glyphPaint = new TextPaint(Paint.ANTI_ALIAS_FLAG);
    private final TextPaint badgeTextPaint = new TextPaint(Paint.ANTI_ALIAS_FLAG);
    private final TextPaint subTextPaint = new TextPaint(Paint.ANTI_ALIAS_FLAG);

    private final RectF arcRect = new RectF();
    private final RectF pillRect = new RectF();
    private final RectF quickPillRect = new RectF();

    public OverlayRadialArcView(
        Context context,
        int anchorScreenX,
        int anchorScreenY,
        int screenWidth,
        int screenHeight,
        int statusBarOffsetPx,
        boolean oneStrokeMode,
        String quickPillLabel,
        List<ArcAppEntry> initialApps,
        Listener listener
    ) {
        super(context);
        this.density = context.getResources().getDisplayMetrics().density;
        this.statusBarOffsetPx = statusBarOffsetPx;
        this.oneStrokeMode = oneStrokeMode;
        this.quickPillLabel = quickPillLabel == null ? "" : quickPillLabel;
        this.listener = listener;

        this.openLeft = anchorScreenX >= screenWidth * 0.5f;
        int minEdgeMargin = dp(24);
        int neededInward = dp(176);
        if (openLeft) {
            this.hubX = clampFloat(anchorScreenX, neededInward, Math.max(neededInward, screenWidth - minEdgeMargin));
        } else {
            int maxLeftHub = Math.max(minEdgeMargin, screenWidth - neededInward);
            this.hubX = clampFloat(anchorScreenX, minEdgeMargin, maxLeftHub);
        }
        float viewAnchorY = anchorScreenY - statusBarOffsetPx;
        float verticalSafe = dp(176);
        int viewH = Math.max(1, screenHeight - statusBarOffsetPx);
        this.hubY = clampFloat(viewAnchorY, verticalSafe, Math.max(verticalSafe, viewH - verticalSafe));

        outerTrackPaint.setStyle(Paint.Style.STROKE);
        outerTrackPaint.setStrokeCap(Paint.Cap.ROUND);
        outerTrackBorderPaint.setStyle(Paint.Style.STROKE);
        outerTrackBorderPaint.setStrokeCap(Paint.Cap.ROUND);
        innerTrackPaint.setStyle(Paint.Style.STROKE);
        innerTrackPaint.setStrokeCap(Paint.Cap.ROUND);
        slotFillPaint.setStyle(Paint.Style.FILL);
        slotStrokePaint.setStyle(Paint.Style.STROKE);
        hoverGlowPaint.setStyle(Paint.Style.FILL);
        hubFillPaint.setStyle(Paint.Style.FILL);
        hubRingPaint.setStyle(Paint.Style.STROKE);
        pinDotPaint.setStyle(Paint.Style.FILL);
        scrollRailPaint.setStyle(Paint.Style.STROKE);
        scrollRailPaint.setStrokeCap(Paint.Cap.ROUND);
        scrollThumbPaint.setStyle(Paint.Style.STROKE);
        scrollThumbPaint.setStrokeCap(Paint.Cap.ROUND);
        badgeBgPaint.setStyle(Paint.Style.FILL);
        badgeBorderPaint.setStyle(Paint.Style.STROKE);

        glyphPaint.setTextAlign(Paint.Align.CENTER);
        badgeTextPaint.setTextAlign(Paint.Align.CENTER);
        badgeTextPaint.setFakeBoldText(true);
        subTextPaint.setTextAlign(Paint.Align.CENTER);

        setFocusableInTouchMode(true);
        setApps(initialApps);
        animateOpen();
    }

    /**
     * Pure static slot angle helper (0 deg = +X East, 90 deg = +Y South, 180 deg = -X West, -90/270 = -Y North).
     * Slot 0 is always at the TOP of the semi-arc and Slot (count-1) is always at the BOTTOM.
     */
    public static float computeArcSlotAngleDeg(boolean openLeft, float slotPosition, int slotCount, float spanDeg) {
        if (slotCount <= 1) {
            return openLeft ? 180f : 0f;
        }
        float step = spanDeg / (slotCount - 1);
        if (openLeft) {
            // 180 + span/2 (e.g. 252.5 deg = Top-Left) -> 180 - span/2 (e.g. 107.5 deg = Bottom-Left)
            return (180f + spanDeg * 0.5f) - slotPosition * step;
        } else {
            // -span/2 (e.g. -72.5 deg = Top-Right) -> +span/2 (e.g. +72.5 deg = Bottom-Right)
            return (-spanDeg * 0.5f) + slotPosition * step;
        }
    }

    /**
     * Returns angular offset from the top of the semi-arc in [0 .. spanDeg] (or outside if beyond ends).
     */
    public static float relativeSweepFromTopDeg(boolean openLeft, float dx, float dy, float spanDeg) {
        double rad = Math.atan2(dy, dx);
        float deg = (float) Math.toDegrees(rad); // -180 .. +180
        if (openLeft) {
            // Normalize around 180 deg into [0 .. 360)
            float norm = deg < 0f ? deg + 360f : deg;
            float topAngle = 180f + spanDeg * 0.5f;
            return topAngle - norm;
        } else {
            float topAngle = -spanDeg * 0.5f;
            return deg - topAngle;
        }
    }

    /**
     * Pure hit-test classifier returning packed (zone << 16) | (slotIndex & 0xFFFF), or 0 for none.
     */
    public static int classifyPolarHit(
        boolean openLeft,
        float dx,
        float dy,
        float centerRadiusPx,
        float innerRadiusPx,
        float outerRadiusPx,
        float outerMaxRadiusPx,
        int visibleOuterCount
    ) {
        float dist = (float) Math.hypot(dx, dy);
        if (dist <= centerRadiusPx) {
            return (ZONE_CENTER << 16);
        }
        if (dist > outerMaxRadiusPx) {
            return 0;
        }
        // Reject touches behind the semi-arc backplane
        if (openLeft && dx > centerRadiusPx * 0.65f) return 0;
        if (!openLeft && dx < -centerRadiusPx * 0.65f) return 0;

        float midBoundary = (innerRadiusPx + outerRadiusPx) * 0.5f;
        if (dist <= midBoundary) {
            float rel = relativeSweepFromTopDeg(openLeft, dx, dy, INNER_SPAN_DEG);
            if (rel < -22f || rel > INNER_SPAN_DEG + 22f) return 0;
            float step = INNER_SPAN_DEG / (INNER_SLOT_COUNT - 1);
            int idx = clampInt(Math.round(rel / step), 0, INNER_SLOT_COUNT - 1);
            return (ZONE_INNER << 16) | idx;
        } else {
            if (visibleOuterCount <= 0) return 0;
            float rel = relativeSweepFromTopDeg(openLeft, dx, dy, OUTER_SPAN_DEG);
            if (rel < -22f || rel > OUTER_SPAN_DEG + 22f) return 0;
            if (visibleOuterCount == 1) return (ZONE_OUTER << 16);
            float step = OUTER_SPAN_DEG / (VISIBLE_OUTER_SLOTS - 1);
            int slot = clampInt(Math.round(rel / step), 0, visibleOuterCount - 1);
            return (ZONE_OUTER << 16) | slot;
        }
    }

    public void setApps(List<ArcAppEntry> nextApps) {
        apps.clear();
        if (nextApps != null) {
            apps.addAll(nextApps);
        }
        float maxScroll = maxScrollOffset();
        if (scrollSlotOffset > maxScroll) scrollSlotOffset = maxScroll;
        if (scrollSlotOffset < 0f) scrollSlotOffset = 0f;
        invalidate();
    }

    public void setQuickPillLabel(String label) {
        this.quickPillLabel = label == null ? "" : label;
        invalidate();
    }

    public boolean isClosing() {
        return closing;
    }

    public void onExternalOneStrokeMove(float rawX, float rawY) {
        if (closing || !oneStrokeMode) return;
        lastOneStrokeRawX = rawX;
        lastOneStrokeRawY = rawY;
        float vx = rawX;
        float vy = rawY - statusBarOffsetPx;
        updateHoverAt(vx, vy, true);
        boolean onMoveSlot = hoveredZone == ZONE_INNER
            && hoveredIndex >= 0
            && hoveredIndex < INNER_IDS.length
            && COPILOT_MOVE_BALL.equals(INNER_IDS[hoveredIndex]);
        if (onMoveSlot) {
            if (!oneStrokeMoveDwellScheduled) {
                oneStrokeMoveDwellScheduled = true;
                mainHandler.removeCallbacks(oneStrokeMoveDwellRunnable);
                mainHandler.postDelayed(oneStrokeMoveDwellRunnable, 360L);
            }
        } else if (oneStrokeMoveDwellScheduled) {
            oneStrokeMoveDwellScheduled = false;
            mainHandler.removeCallbacks(oneStrokeMoveDwellRunnable);
        }
    }

    public void onExternalOneStrokeRelease(float rawX, float rawY) {
        cancelOneStrokeMoveDwell();
        if (closing) return;
        float vx = rawX;
        float vy = rawY - statusBarOffsetPx;
        updateHoverAt(vx, vy, false);

        if (hoveredZone == ZONE_OUTER && hoveredIndex >= 0 && hoveredIndex < apps.size()) {
            ArcAppEntry target = apps.get(hoveredIndex);
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            animateClose(() -> listener.onLaunchApp(target));
            return;
        }
        if (hoveredZone == ZONE_INNER && hoveredIndex >= 0 && hoveredIndex < INNER_IDS.length) {
            String actionId = INNER_IDS[hoveredIndex];
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            animateClose(() -> listener.onTriggerCopilot(actionId));
            return;
        }
        // Released on center hub (or neutral inner zone) -> stay open interactively!
        oneStrokeMode = false;
        hoveredZone = ZONE_NONE;
        hoveredIndex = -1;
        requestFocus();
        invalidate();
    }

    private void cancelOneStrokeMoveDwell() {
        oneStrokeMoveDwellScheduled = false;
        mainHandler.removeCallbacks(oneStrokeMoveDwellRunnable);
    }

    private void triggerOneStrokeMoveDwell() {
        oneStrokeMoveDwellScheduled = false;
        if (closing || !oneStrokeMode) return;
        if (hoveredZone == ZONE_INNER
            && hoveredIndex >= 0
            && hoveredIndex < INNER_IDS.length
            && COPILOT_MOVE_BALL.equals(INNER_IDS[hoveredIndex])) {
            performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
            listener.onOneStrokePromoteToBallDrag(lastOneStrokeRawX, lastOneStrokeRawY);
        }
    }

    public void dismissAnimated() {
        animateClose(listener::onRequestDismiss);
    }

    private void animateOpen() {
        if (openAnimator != null) openAnimator.cancel();
        openProgress = 0f;
        openAnimator = ValueAnimator.ofFloat(0f, 1f);
        openAnimator.setDuration(240L);
        openAnimator.setInterpolator(new OvershootInterpolator(1.18f));
        openAnimator.addUpdateListener(anim -> {
            openProgress = (Float) anim.getAnimatedValue();
            invalidate();
        });
        openAnimator.start();
    }

    private void animateClose(Runnable onEnd) {
        if (closing) return;
        closing = true;
        cancelOneStrokeMoveDwell();
        mainHandler.removeCallbacks(outerLongPressRunnable);
        if (openAnimator != null) openAnimator.cancel();
        if (snapAnimator != null) snapAnimator.cancel();
        ValueAnimator closeAnim = ValueAnimator.ofFloat(Math.max(0.05f, openProgress), 0f);
        closeAnim.setDuration(165L);
        closeAnim.setInterpolator(new DecelerateInterpolator(1.4f));
        closeAnim.addUpdateListener(anim -> {
            openProgress = (Float) anim.getAnimatedValue();
            invalidate();
        });
        closeAnim.addListener(new AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(Animator animation) {
                if (onEnd != null) onEnd.run();
            }
        });
        closeAnim.start();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
            dismissAnimated();
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        if (closing) return true;
        if (oneStrokeMode) return true;

        int action = event.getActionMasked();
        if (action == MotionEvent.ACTION_OUTSIDE) {
            dismissAnimated();
            return false;
        }

        float x = event.getX();
        float y = event.getY();
        float rawX = event.getRawX();
        float rawY = event.getRawY();

        switch (action) {
            case MotionEvent.ACTION_DOWN: {
                if (snapAnimator != null) snapAnimator.cancel();
                downX = x;
                downY = y;
                downRawX = rawX;
                downRawY = rawY;
                longPressConsumed = false;

                if (!quickPillRect.isEmpty() && quickPillRect.contains(x, y)) {
                    touchMode = TOUCH_QUICK_PILL;
                    invalidate();
                    return true;
                }

                int hit = hitTestViewPoint(x, y);
                int zone = (hit >>> 16) & 0xFF;
                int slot = hit & 0xFFFF;
                if (zone == ZONE_CENTER) {
                    touchMode = TOUCH_CENTER_CANDIDATE;
                    hoveredZone = ZONE_CENTER;
                    hoveredIndex = 0;
                } else if (zone == ZONE_INNER) {
                    touchMode = TOUCH_INNER_TAP;
                    hoveredZone = ZONE_INNER;
                    hoveredIndex = slot;
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                } else if (zone == ZONE_OUTER) {
                    touchMode = TOUCH_OUTER_TAP_OR_SCROLL;
                    int appIdx = slotToAppIndex(slot);
                    hoveredZone = ZONE_OUTER;
                    hoveredIndex = appIdx;
                    scrollStartAngleDeg = relativeSweepFromTopDeg(openLeft, x - hubX, y - hubY, OUTER_SPAN_DEG);
                    scrollStartSlotOffset = scrollSlotOffset;
                    lastDetentSlot = Math.round(scrollSlotOffset);
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    mainHandler.removeCallbacks(outerLongPressRunnable);
                    mainHandler.postDelayed(outerLongPressRunnable, 430L);
                } else {
                    touchMode = TOUCH_OUTSIDE;
                    hoveredZone = ZONE_NONE;
                    hoveredIndex = -1;
                }
                invalidate();
                return true;
            }

            case MotionEvent.ACTION_MOVE: {
                float moveDist = (float) Math.hypot(x - downX, y - downY);
                if (touchMode == TOUCH_CENTER_CANDIDATE && moveDist > dp(10)) {
                    touchMode = TOUCH_CENTER_DRAGGING_BALL;
                    hoveredZone = ZONE_NONE;
                    hoveredIndex = -1;
                    performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                    // Fade arc to subtle ghost while repositioning the ball
                    openProgress = 0.18f;
                }
                if (touchMode == TOUCH_CENTER_DRAGGING_BALL) {
                    listener.onCenterDragMove(rawX, rawY);
                    invalidate();
                    return true;
                }
                if (touchMode == TOUCH_OUTER_TAP_OR_SCROLL && moveDist > dp(10)) {
                    mainHandler.removeCallbacks(outerLongPressRunnable);
                    if (apps.size() > VISIBLE_OUTER_SLOTS) {
                        touchMode = TOUCH_OUTER_SCROLLING;
                        hoveredZone = ZONE_NONE;
                        hoveredIndex = -1;
                    } else {
                        updateHoverAt(x, y, true);
                    }
                }
                if (touchMode == TOUCH_OUTER_SCROLLING) {
                    float curSweep = relativeSweepFromTopDeg(openLeft, x - hubX, y - hubY, OUTER_SPAN_DEG);
                    float stepDeg = OUTER_SPAN_DEG / (VISIBLE_OUTER_SLOTS - 1);
                    float deltaSlots = (scrollStartAngleDeg - curSweep) / stepDeg;
                    float maxOff = maxScrollOffset();
                    float rawNext = scrollStartSlotOffset + deltaSlots;
                    if (rawNext < 0f) {
                        scrollSlotOffset = rawNext * 0.25f;
                    } else if (rawNext > maxOff) {
                        scrollSlotOffset = maxOff + (rawNext - maxOff) * 0.25f;
                    } else {
                        scrollSlotOffset = rawNext;
                    }
                    int nearestSlot = clampInt(Math.round(scrollSlotOffset), 0, Math.round(maxOff));
                    if (nearestSlot != lastDetentSlot) {
                        lastDetentSlot = nearestSlot;
                        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    }
                    invalidate();
                    return true;
                }
                if (touchMode == TOUCH_INNER_TAP) {
                    if (hoveredZone == ZONE_INNER
                        && hoveredIndex >= 0
                        && hoveredIndex < INNER_IDS.length
                        && COPILOT_MOVE_BALL.equals(INNER_IDS[hoveredIndex])
                        && moveDist > dp(10)) {
                        touchMode = TOUCH_CENTER_DRAGGING_BALL;
                        hoveredZone = ZONE_NONE;
                        hoveredIndex = -1;
                        performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                        openProgress = 0.18f;
                        listener.onCenterDragMove(rawX, rawY);
                        invalidate();
                        return true;
                    }
                    updateHoverAt(x, y, true);
                }
                return true;
            }

            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL: {
                mainHandler.removeCallbacks(outerLongPressRunnable);
                boolean isUp = action == MotionEvent.ACTION_UP;

                if (touchMode == TOUCH_CENTER_DRAGGING_BALL) {
                    touchMode = TOUCH_IDLE;
                    listener.onCenterDragEnd(rawX, rawY);
                    listener.onRequestDismiss();
                    return true;
                }
                if (longPressConsumed) {
                    touchMode = TOUCH_IDLE;
                    hoveredZone = ZONE_NONE;
                    hoveredIndex = -1;
                    invalidate();
                    return true;
                }
                if (touchMode == TOUCH_OUTER_SCROLLING) {
                    touchMode = TOUCH_IDLE;
                    snapScrollToNearestSlot();
                    return true;
                }
                if (isUp && touchMode == TOUCH_QUICK_PILL && quickPillRect.contains(x, y)) {
                    touchMode = TOUCH_IDLE;
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    animateClose(listener::onTapQuickPill);
                    return true;
                }
                if (isUp && touchMode == TOUCH_CENTER_CANDIDATE) {
                    touchMode = TOUCH_IDLE;
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    animateClose(listener::onTapCenterHub);
                    return true;
                }
                if (isUp && touchMode == TOUCH_OUTER_TAP_OR_SCROLL) {
                    touchMode = TOUCH_IDLE;
                    if (hoveredZone == ZONE_OUTER && hoveredIndex >= 0 && hoveredIndex < apps.size()) {
                        ArcAppEntry target = apps.get(hoveredIndex);
                        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                        animateClose(() -> listener.onLaunchApp(target));
                        return true;
                    }
                }
                if (isUp && touchMode == TOUCH_INNER_TAP) {
                    touchMode = TOUCH_IDLE;
                    if (hoveredZone == ZONE_INNER && hoveredIndex >= 0 && hoveredIndex < INNER_IDS.length) {
                        String actionId = INNER_IDS[hoveredIndex];
                        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                        animateClose(() -> listener.onTriggerCopilot(actionId));
                        return true;
                    }
                }
                if (isUp && touchMode == TOUCH_OUTSIDE && Math.hypot(x - downX, y - downY) < dp(16)) {
                    touchMode = TOUCH_IDLE;
                    dismissAnimated();
                    return true;
                }

                touchMode = TOUCH_IDLE;
                hoveredZone = ZONE_NONE;
                hoveredIndex = -1;
                invalidate();
                return true;
            }
        }
        return true;
    }

    private void triggerOuterPinLongPress() {
        if (closing || touchMode != TOUCH_OUTER_TAP_OR_SCROLL) return;
        if (hoveredZone != ZONE_OUTER || hoveredIndex < 0 || hoveredIndex >= apps.size()) return;
        longPressConsumed = true;
        ArcAppEntry target = apps.get(hoveredIndex);
        performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        target.pinned = listener.onTogglePinApp(target);
        invalidate();
    }

    private void snapScrollToNearestSlot() {
        float target = clampFloat(Math.round(scrollSlotOffset), 0f, maxScrollOffset());
        if (Math.abs(target - scrollSlotOffset) < 0.01f) {
            scrollSlotOffset = target;
            invalidate();
            return;
        }
        snapAnimator = ValueAnimator.ofFloat(scrollSlotOffset, target);
        snapAnimator.setDuration(170L);
        snapAnimator.setInterpolator(new DecelerateInterpolator());
        snapAnimator.addUpdateListener(anim -> {
            scrollSlotOffset = (Float) anim.getAnimatedValue();
            invalidate();
        });
        snapAnimator.start();
    }

    private void updateHoverAt(float vx, float vy, boolean withHaptics) {
        int hit = hitTestViewPoint(vx, vy);
        int zone = (hit >>> 16) & 0xFF;
        int rawSlot = hit & 0xFFFF;
        int resolvedIdx = -1;
        if (zone == ZONE_CENTER) {
            resolvedIdx = 0;
        } else if (zone == ZONE_INNER) {
            resolvedIdx = rawSlot;
        } else if (zone == ZONE_OUTER) {
            resolvedIdx = slotToAppIndex(rawSlot);
            if (resolvedIdx < 0 || resolvedIdx >= apps.size()) {
                zone = ZONE_NONE;
                resolvedIdx = -1;
            }
        }
        if (zone != hoveredZone || resolvedIdx != hoveredIndex) {
            hoveredZone = zone;
            hoveredIndex = resolvedIdx;
            if (withHaptics && (zone == ZONE_INNER || zone == ZONE_OUTER)) {
                performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            }
            invalidate();
        }
    }

    private int hitTestViewPoint(float vx, float vy) {
        int visibleCount = Math.min(VISIBLE_OUTER_SLOTS, apps.size());
        return classifyPolarHit(
            openLeft,
            vx - hubX,
            vy - hubY,
            dp(30),
            dp(74),
            dp(134),
            dp(180),
            visibleCount
        );
    }

    private int slotToAppIndex(int visibleSlot) {
        int base = clampInt(Math.round(scrollSlotOffset), 0, Math.round(maxScrollOffset()));
        return base + visibleSlot;
    }

    private float maxScrollOffset() {
        return Math.max(0, apps.size() - VISIBLE_OUTER_SLOTS);
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        if (touchMode == TOUCH_CENTER_DRAGGING_BALL) {
            return;
        }

        float p = clampFloat(openProgress, 0f, 1.15f);
        float alphaP = clampFloat(openProgress, 0f, 1f);
        boolean dark = AstmoraOverlayService.OverlayTheme.dark(getContext());
        int accent = AstmoraOverlayService.OverlayTheme.brandBright(getContext());
        int fg = AstmoraOverlayService.OverlayTheme.sidebarForeground(getContext());
        int mutedFg = AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(getContext());

        // 1. Soft radial focus scrim around the hub
        float scrimR = dp(245);
        backdropPaint.setShader(new RadialGradient(
            hubX,
            hubY,
            scrimR,
            new int[] {
                Color.argb(Math.round((dark ? 118 : 76) * alphaP), 0, 0, 0),
                Color.argb(Math.round((dark ? 54 : 30) * alphaP), 0, 0, 0),
                Color.argb(0, 0, 0, 0)
            },
            new float[] { 0f, 0.68f, 1f },
            Shader.TileMode.CLAMP
        ));
        canvas.drawRect(0, 0, getWidth(), getHeight(), backdropPaint);

        float rOuter = dp(134) * p;
        float rInner = dp(74) * p;
        float startArc = openLeft ? (180f - OUTER_SPAN_DEG * 0.5f) : (-OUTER_SPAN_DEG * 0.5f);
        float innerStartArc = openLeft ? (180f - INNER_SPAN_DEG * 0.5f) : (-INNER_SPAN_DEG * 0.5f);

        // 2. Frosted curved outer & inner tracks
        if (rOuter > dp(12)) {
            outerTrackPaint.setStrokeWidth(dp(52) * Math.min(1f, p));
            outerTrackPaint.setColor(dark
                ? Color.argb(Math.round(188 * alphaP), 24, 28, 34)
                : Color.argb(Math.round(208 * alphaP), 248, 250, 252));
            arcRect.set(hubX - rOuter, hubY - rOuter, hubX + rOuter, hubY + rOuter);
            canvas.drawArc(arcRect, startArc, OUTER_SPAN_DEG, false, outerTrackPaint);

            outerTrackBorderPaint.setStrokeWidth(dp(53) * Math.min(1f, p));
            outerTrackBorderPaint.setColor(dark
                ? Color.argb(Math.round(32 * alphaP), 255, 255, 255)
                : Color.argb(Math.round(36 * alphaP), 15, 23, 42));
            // Subtle inner arc track
            innerTrackPaint.setStrokeWidth(dp(36) * Math.min(1f, p));
            innerTrackPaint.setColor(dark
                ? Color.argb(Math.round(156 * alphaP), 30, 35, 42)
                : Color.argb(Math.round(188 * alphaP), 241, 245, 249));
            arcRect.set(hubX - rInner, hubY - rInner, hubX + rInner, hubY + rInner);
            canvas.drawArc(arcRect, innerStartArc, INNER_SPAN_DEG, false, innerTrackPaint);
        }

        // 3. Outer rotary scroll indicator rail (when apps.size() > VISIBLE_OUTER_SLOTS)
        if (apps.size() > VISIBLE_OUTER_SLOTS && rOuter > dp(20)) {
            float railR = rOuter + dp(31);
            arcRect.set(hubX - railR, hubY - railR, hubX + railR, hubY + railR);
            scrollRailPaint.setStrokeWidth(dp(2));
            scrollRailPaint.setColor(dark
                ? Color.argb(Math.round(45 * alphaP), 255, 255, 255)
                : Color.argb(Math.round(45 * alphaP), 20, 24, 30));
            canvas.drawArc(arcRect, startArc, OUTER_SPAN_DEG, false, scrollRailPaint);

            float maxOff = Math.max(1f, maxScrollOffset());
            float thumbFraction = Math.max(0.16f, (float) VISIBLE_OUTER_SLOTS / apps.size());
            float thumbSweep = OUTER_SPAN_DEG * thumbFraction;
            float normScroll = clampFloat(scrollSlotOffset / maxOff, 0f, 1f);
            float travel = OUTER_SPAN_DEG - thumbSweep;
            float thumbStart = openLeft
                ? (startArc + travel * (1f - normScroll))
                : (startArc + travel * normScroll);
            scrollThumbPaint.setStrokeWidth(dp(3));
            scrollThumbPaint.setColor(Color.argb(
                Math.round(215 * alphaP),
                Color.red(accent),
                Color.green(accent),
                Color.blue(accent)
            ));
            canvas.drawArc(arcRect, thumbStart, thumbSweep, false, scrollThumbPaint);
        }

        // 4. Inner AI Copilot & Move Ring Nodes (5 slots)
        glyphPaint.setTextSize(dp(13.5f));
        for (int i = 0; i < INNER_SLOT_COUNT; i++) {
            float angleDeg = computeArcSlotAngleDeg(openLeft, i, INNER_SLOT_COUNT, INNER_SPAN_DEG);
            double rad = Math.toRadians(angleDeg);
            float nx = hubX + (float) Math.cos(rad) * rInner;
            float ny = hubY + (float) Math.sin(rad) * rInner;
            boolean hovered = (hoveredZone == ZONE_INNER && hoveredIndex == i);
            float nodeScale = (hovered ? 1.24f : 1.0f) * Math.min(1f, p);
            float nodeR = dp(16.5f) * nodeScale;

            if (hovered) {
                hoverGlowPaint.setColor(Color.argb(68, Color.red(accent), Color.green(accent), Color.blue(accent)));
                canvas.drawCircle(nx, ny, nodeR + dp(5), hoverGlowPaint);
            }
            slotFillPaint.setColor(hovered
                ? Color.argb(Math.round(235 * alphaP), Color.red(accent), Color.green(accent), Color.blue(accent))
                : (dark ? Color.argb(Math.round(220 * alphaP), 40, 46, 55) : Color.argb(Math.round(235 * alphaP), 255, 255, 255)));
            canvas.drawCircle(nx, ny, nodeR, slotFillPaint);

            slotStrokePaint.setStrokeWidth(dp(1));
            slotStrokePaint.setColor(hovered
                ? Color.argb(Math.round(240 * alphaP), 255, 255, 255)
                : (dark ? Color.argb(Math.round(52 * alphaP), 255, 255, 255) : Color.argb(Math.round(42 * alphaP), 15, 23, 42)));
            canvas.drawCircle(nx, ny, nodeR, slotStrokePaint);

            glyphPaint.setColor(hovered
                ? (dark ? Color.rgb(16, 18, 20) : Color.WHITE)
                : (i == 0 ? accent : fg));
            glyphPaint.setAlpha(Math.round(255 * alphaP));
            float baseline = ny - (glyphPaint.descent() + glyphPaint.ascent()) * 0.5f;
            canvas.drawText(INNER_GLYPHS[i], nx, baseline, glyphPaint);
        }

        // 5. Outer App Ring Nodes (smoothly interpolated along rotary scrollSlotOffset)
        int firstIdx = Math.max(0, (int) Math.floor(scrollSlotOffset) - 1);
        int lastIdx = Math.min(apps.size() - 1, (int) Math.ceil(scrollSlotOffset) + VISIBLE_OUTER_SLOTS);
        for (int appIdx = firstIdx; appIdx <= lastIdx; appIdx++) {
            float slotPos = appIdx - scrollSlotOffset;
            if (slotPos < -0.55f || slotPos > (VISIBLE_OUTER_SLOTS - 1) + 0.55f) continue;

            float edgeFade = 1f;
            if (slotPos < 0f) edgeFade = clampFloat(1f + slotPos / 0.55f, 0f, 1f);
            else if (slotPos > VISIBLE_OUTER_SLOTS - 1) {
                edgeFade = clampFloat(1f - (slotPos - (VISIBLE_OUTER_SLOTS - 1)) / 0.55f, 0f, 1f);
            }
            float itemAlpha = alphaP * edgeFade;
            if (itemAlpha <= 0.03f) continue;

            float angleDeg = computeArcSlotAngleDeg(openLeft, slotPos, VISIBLE_OUTER_SLOTS, OUTER_SPAN_DEG);
            double rad = Math.toRadians(angleDeg);
            float ax = hubX + (float) Math.cos(rad) * rOuter;
            float ay = hubY + (float) Math.sin(rad) * rOuter;

            boolean hovered = (hoveredZone == ZONE_OUTER && hoveredIndex == appIdx);
            float scale = (hovered ? 1.26f : 1.0f) * (0.75f + 0.25f * edgeFade) * Math.min(1f, p);
            float badgeR = dp(23) * scale;

            if (hovered) {
                hoverGlowPaint.setColor(Color.argb(
                    Math.round(88 * itemAlpha),
                    Color.red(accent),
                    Color.green(accent),
                    Color.blue(accent)
                ));
                canvas.drawCircle(ax, ay, badgeR + dp(6), hoverGlowPaint);
            }

            slotFillPaint.setColor(dark
                ? Color.argb(Math.round((hovered ? 245 : 210) * itemAlpha), 36, 41, 49)
                : Color.argb(Math.round((hovered ? 252 : 236) * itemAlpha), 255, 255, 255));
            canvas.drawCircle(ax, ay, badgeR, slotFillPaint);

            slotStrokePaint.setStrokeWidth(hovered ? dp(2) : dp(1));
            slotStrokePaint.setColor(hovered
                ? Color.argb(Math.round(245 * itemAlpha), Color.red(accent), Color.green(accent), Color.blue(accent))
                : (dark ? Color.argb(Math.round(48 * itemAlpha), 255, 255, 255) : Color.argb(Math.round(36 * itemAlpha), 15, 23, 42)));
            canvas.drawCircle(ax, ay, badgeR, slotStrokePaint);

            ArcAppEntry entry = apps.get(appIdx);
            if (entry.icon != null) {
                int halfIcon = Math.round(dp(15) * scale);
                entry.icon.setBounds(
                    Math.round(ax) - halfIcon,
                    Math.round(ay) - halfIcon,
                    Math.round(ax) + halfIcon,
                    Math.round(ay) + halfIcon
                );
                entry.icon.setAlpha(Math.round(255 * itemAlpha));
                entry.icon.draw(canvas);
                entry.icon.setAlpha(255);
            }

            if (entry.pinned) {
                pinDotPaint.setColor(Color.argb(
                    Math.round(240 * itemAlpha),
                    Color.red(accent),
                    Color.green(accent),
                    Color.blue(accent)
                ));
                canvas.drawCircle(ax + badgeR * 0.68f, ay - badgeR * 0.68f, dp(3.5f), pinDotPaint);
            }
        }

        // 6. Center Star Hub
        boolean hubHovered = (hoveredZone == ZONE_CENTER);
        float hubR = dp(24) * (hubHovered ? 1.08f : 1.0f);
        hubFillPaint.setColor(dark
            ? Color.argb(Math.round(238 * alphaP), 24, 28, 34)
            : Color.argb(Math.round(245 * alphaP), 255, 255, 255));
        canvas.drawCircle(hubX, hubY, hubR, hubFillPaint);
        hubRingPaint.setStrokeWidth(dp(1.8f));
        hubRingPaint.setColor(Color.argb(
            Math.round((hubHovered ? 245 : 175) * alphaP),
            Color.red(accent),
            Color.green(accent),
            Color.blue(accent)
        ));
        canvas.drawCircle(hubX, hubY, hubR, hubRingPaint);

        glyphPaint.setTextSize(dp(15));
        glyphPaint.setColor(accent);
        glyphPaint.setAlpha(Math.round(255 * alphaP));
        String centerGlyph = oneStrokeMode ? "✦" : "⌂";
        float centerBase = hubY - (glyphPaint.descent() + glyphPaint.ascent()) * 0.5f;
        canvas.drawText(centerGlyph, hubX, centerBase, glyphPaint);

        // 7. Floating Context Label Pill (above or below the semi-arc so thumb never blocks it)
        drawFloatingContextHeader(canvas, alphaP, dark, accent, fg, mutedFg);
    }

    private void drawFloatingContextHeader(
        Canvas canvas,
        float alphaP,
        boolean dark,
        int accent,
        int fg,
        int mutedFg
    ) {
        String title;
        String subtitle = "";
        if (hoveredZone == ZONE_OUTER && hoveredIndex >= 0 && hoveredIndex < apps.size()) {
            ArcAppEntry app = apps.get(hoveredIndex);
            title = (app.pinned ? "★ " : "") + app.label;
            subtitle = oneStrokeMode ? "松手小窗打开" : "轻点小窗打开 · 长按置顶";
        } else if (hoveredZone == ZONE_INNER && hoveredIndex >= 0 && hoveredIndex < INNER_TITLES.length) {
            title = INNER_TITLES[hoveredIndex];
            if (COPILOT_MOVE_BALL.equals(INNER_IDS[hoveredIndex])) {
                subtitle = oneStrokeMode ? "松手开启移动 · 停住直接拖走" : "点选开启移动 · 按住直接拖走";
            } else {
                subtitle = oneStrokeMode ? "松手立即触发" : "点击立即执行";
            }
        } else if (hoveredZone == ZONE_CENTER) {
            title = oneStrokeMode ? "松手驻留半弧盘" : "打开 Astmora 工作台";
            subtitle = oneStrokeMode ? "向外滑选小窗应用或内圈动作" : "轻点进工作台 · 内圈 ✥ 可移球";
        } else if (apps.isEmpty()) {
            title = "正在加载本机应用…";
        } else if (oneStrokeMode) {
            title = "滑动小窗打开应用或触发内圈";
            subtitle = "滑至 ✥ 可移动悬浮球";
        } else {
            int start = clampInt(Math.round(scrollSlotOffset) + 1, 1, apps.size());
            int end = Math.min(apps.size(), start + VISIBLE_OUTER_SLOTS - 1);
            title = "半弧小窗圈 (" + start + "-" + end + "/" + apps.size() + ")";
            subtitle = "轻点小窗 · 拨圈翻页 · 选 ✥ 移球";
        }

        badgeTextPaint.setTextSize(dp(13));
        subTextPaint.setTextSize(dp(10.5f));
        float titleW = badgeTextPaint.measureText(title);
        float subW = TextUtils.isEmpty(subtitle) ? 0f : subTextPaint.measureText(subtitle);
        float pillW = Math.max(dp(132), Math.max(titleW, subW) + dp(28));
        float pillH = TextUtils.isEmpty(subtitle) ? dp(32) : dp(46);

        float preferredCy = hubY - dp(194);
        if (preferredCy - pillH * 0.5f < dp(14)) {
            preferredCy = hubY + dp(194);
        }
        float preferredCx = openLeft ? (hubX - dp(86)) : (hubX + dp(86));
        float pillLeft = clampFloat(preferredCx - pillW * 0.5f, dp(12), Math.max(dp(12), getWidth() - pillW - dp(12)));
        float pillTop = clampFloat(preferredCy - pillH * 0.5f, dp(12), Math.max(dp(12), getHeight() - pillH - dp(12)));
        pillRect.set(pillLeft, pillTop, pillLeft + pillW, pillTop + pillH);

        badgeBgPaint.setColor(dark
            ? Color.argb(Math.round(232 * alphaP), 22, 25, 31)
            : Color.argb(Math.round(242 * alphaP), 255, 255, 255));
        badgeBorderPaint.setStrokeWidth(dp(1));
        badgeBorderPaint.setColor(dark
            ? Color.argb(Math.round(54 * alphaP), 255, 255, 255)
            : Color.argb(Math.round(38 * alphaP), 15, 23, 42));
        canvas.drawRoundRect(pillRect, pillH * 0.5f, pillH * 0.5f, badgeBgPaint);
        canvas.drawRoundRect(pillRect, pillH * 0.5f, pillH * 0.5f, badgeBorderPaint);

        badgeTextPaint.setColor(fg);
        badgeTextPaint.setAlpha(Math.round(255 * alphaP));
        if (TextUtils.isEmpty(subtitle)) {
            float ty = pillRect.centerY() - (badgeTextPaint.descent() + badgeTextPaint.ascent()) * 0.5f;
            canvas.drawText(title, pillRect.centerX(), ty, badgeTextPaint);
        } else {
            float ty = pillRect.top + dp(19);
            canvas.drawText(title, pillRect.centerX(), ty, badgeTextPaint);
            subTextPaint.setColor(mutedFg);
            subTextPaint.setAlpha(Math.round(235 * alphaP));
            canvas.drawText(subtitle, pillRect.centerX(), pillRect.top + dp(35), subTextPaint);
        }

        // Optional Quick Pill (Unread notification or Stash shortcut) in Stay-Open mode
        quickPillRect.setEmpty();
        if (!oneStrokeMode && !TextUtils.isEmpty(quickPillLabel)) {
            subTextPaint.setTextSize(dp(11.5f));
            float qw = subTextPaint.measureText(quickPillLabel) + dp(22);
            float qh = dp(28);
            float qTop = pillRect.bottom + dp(6);
            if (qTop + qh > getHeight() - dp(12)) {
                qTop = pillRect.top - qh - dp(6);
            }
            float qLeft = clampFloat(pillRect.centerX() - qw * 0.5f, dp(12), Math.max(dp(12), getWidth() - qw - dp(12)));
            quickPillRect.set(qLeft, qTop, qLeft + qw, qTop + qh);

            badgeBgPaint.setColor(Color.argb(
                Math.round((dark ? 54 : 36) * alphaP),
                Color.red(accent),
                Color.green(accent),
                Color.blue(accent)
            ));
            badgeBorderPaint.setColor(Color.argb(
                Math.round(128 * alphaP),
                Color.red(accent),
                Color.green(accent),
                Color.blue(accent)
            ));
            canvas.drawRoundRect(quickPillRect, qh * 0.5f, qh * 0.5f, badgeBgPaint);
            canvas.drawRoundRect(quickPillRect, qh * 0.5f, qh * 0.5f, badgeBorderPaint);

            subTextPaint.setColor(accent);
            subTextPaint.setAlpha(Math.round(255 * alphaP));
            float qy = quickPillRect.centerY() - (subTextPaint.descent() + subTextPaint.ascent()) * 0.5f;
            canvas.drawText(quickPillLabel, quickPillRect.centerX(), qy, subTextPaint);
        }
    }

    public static List<ArcAppEntry> rankEntries(
        Context context,
        List<ArcAppEntry> all,
        Set<String> pinnedSet,
        List<String> pinnedOrder,
        List<String> recentOrder
    ) {
        List<ArcAppEntry> out = new ArrayList<>();
        if (all == null || all.isEmpty()) return out;
        Set<String> seen = new HashSet<>();
        for (String pkg : pinnedOrder) {
            for (ArcAppEntry item : all) {
                if (pkg.equals(item.packageName) && seen.add(pkg)) {
                    item.pinned = true;
                    out.add(item);
                    break;
                }
            }
        }
        for (String pkg : recentOrder) {
            for (ArcAppEntry item : all) {
                if (pkg.equals(item.packageName) && seen.add(pkg)) {
                    item.pinned = pinnedSet.contains(pkg);
                    out.add(item);
                    break;
                }
            }
        }
        for (ArcAppEntry item : all) {
            if (seen.add(item.packageName)) {
                item.pinned = pinnedSet.contains(item.packageName);
                out.add(item);
            }
        }
        return out;
    }

    private int dp(float v) {
        return Math.round(v * density);
    }

    private static int clampInt(int v, int min, int max) {
        return Math.max(min, Math.min(max, v));
    }

    private static float clampFloat(float v, float min, float max) {
        return Math.max(min, Math.min(max, v));
    }
}
