package ai.astmora.workbench;

/**
 * 原生手势输入状态机（对齐 MoraLink TouchInputController）：
 * - 直触模式：单指轻点左键、长按右键、实时按下并跟手拖拽（down -> move -> up）、双指捏合围绕焦点缩放 / 双指滚轮；
 * - 触控板模式：单指平滑移动虚拟光标、轻点左键、双击按住/长按按住拖拽、双指轻触右键、双指滑动滚轮；
 * - 手机目标模式：直触单指点按、长按与滑动直接映射远端手机手势。
 */
public final class RemoteTouchController {
    public static final int ACTION_DOWN = 0;
    public static final int ACTION_UP = 1;
    public static final int ACTION_MOVE = 2;
    public static final int ACTION_CANCEL = 3;
    public static final int ACTION_POINTER_DOWN = 5;
    public static final int ACTION_POINTER_UP = 6;

    public static final int MODE_DIRECT = 0;
    public static final int MODE_TRACKPAD = 1;

    public static final int BUTTON_LEFT = 1;
    public static final int BUTTON_RIGHT = 2;

    public static final long LONG_PRESS_MS = 450L;
    private static final float TOUCH_SLOP_PX = 18.0f;
    private static final float PINCH_SLOP_PX = 18.0f;
    private static final float WHEEL_THRESHOLD_PX = 14.0f;
    private static final float WHEEL_DELTA_PER_PX = 0.08f;
    private static final float TRACKPAD_GAIN = 1.45f;

    public interface Sink {
        void sendPointer(int normX, int normY);
        void sendButton(int button, boolean pressed, int normX, int normY);
        void sendWheel(int notches, int normX, int normY);
        void sendPhoneSwipe(int x1, int y1, int x2, int y2);
        void sendPhoneTap(int normX, int normY, boolean longPress);
        void sendPhoneTouch(int action, int normX, int normY);
        void sendReset();
        void onOneShotRightClickConsumed();
        void onViewportTransformChanged(float scale, float panX, float panY);
        void onVirtualCursorMoved(int normX, int normY);
    }

    public interface Scheduler {
        Object schedule(long delayMs, Runnable task);
        void cancel(Object token);
    }

    private enum State {
        IDLE,
        DIRECT_PENDING,
        DIRECT_DRAG,
        DIRECT_TWO_FINGER_MAYBE_SCROLL,
        DIRECT_PINCH_PAN,
        TRACKPAD_SINGLE,
        TRACKPAD_DRAG,
        TRACKPAD_TWO_FINGER,
        GESTURE_DONE
    }

    private final Sink sink;
    private final Scheduler scheduler;
    private final boolean phoneTarget;

    private int mode = MODE_DIRECT;
    private int fitMode = RemoteViewportMath.FIT_CONTAIN;
    private State state = State.IDLE;
    private boolean oneShotRightClick = false;
    private boolean leftPressed = false;
    private boolean realtimePhoneTouch = false;
    private boolean phoneTouchPressed = false;

    private float scale = 1.0f;
    private float panX = 0f;
    private float panY = 0f;

    private int cursorNormX = 32768;
    private int cursorNormY = 32768;

    private float downX;
    private float downY;
    private float lastX;
    private float lastY;
    private int downNormX;
    private int downNormY;
    private int lastNormX;
    private int lastNormY;
    private boolean movedBeyondSlop;

    private float lastMidX;
    private float lastMidY;
    private float twoFingerStartMidY;
    private float pinchStartDist;
    private float lastPinchDist;
    private float wheelAccum;
    private long twoFingerDownMs;
    private boolean twoFingerMoved;

    private long lastTapUpMs = -1000L;
    private float lastTapUpX;
    private float lastTapUpY;

    private Object longPressToken;
    private int activeGestureEpoch = 0;

    public RemoteTouchController(Sink sink, Scheduler scheduler, boolean phoneTarget) {
        this.sink = sink;
        this.scheduler = scheduler;
        this.phoneTarget = phoneTarget;
    }

    public void setMode(int nextMode) {
        if (this.mode != nextMode) {
            cancelAll();
            this.mode = nextMode;
        }
    }

    public int getMode() {
        return mode;
    }

    public void setFitMode(int nextFitMode) {
        this.fitMode = nextFitMode;
    }

    public int getFitMode() {
        return fitMode;
    }

    public void setOneShotRightClick(boolean enabled) {
        this.oneShotRightClick = enabled;
    }

    public boolean isOneShotRightClick() {
        return oneShotRightClick;
    }

    public void setRealtimePhoneTouch(boolean enabled) {
        if (this.realtimePhoneTouch != enabled && phoneTouchPressed) {
            phoneTouchPressed = false;
            sink.sendPhoneTouch(ACTION_CANCEL, lastNormX, lastNormY);
        }
        this.realtimePhoneTouch = enabled;
    }

    public float getScale() {
        return scale;
    }

    public float getPanX() {
        return panX;
    }

    public float getPanY() {
        return panY;
    }

    public int getCursorNormX() {
        return cursorNormX;
    }

    public int getCursorNormY() {
        return cursorNormY;
    }

    public void resetZoom() {
        scale = 1.0f;
        panX = 0f;
        panY = 0f;
        sink.onViewportTransformChanged(scale, panX, panY);
    }

    public void reclampZoom(int containerW, int containerH, int videoW, int videoH) {
        int[] rect = RemoteViewportMath.computeBaseRect(containerW, containerH, videoW, videoH, fitMode);
        float[] clamped = RemoteViewportMath.clampPan(scale, panX, panY, containerW, containerH, rect[2], rect[3]);
        scale = clamped[0];
        panX = clamped[1];
        panY = clamped[2];
        sink.onViewportTransformChanged(scale, panX, panY);
    }

    public void onTouch(
            int actionMasked,
            int pointerCount,
            float x0,
            float y0,
            float x1,
            float y1,
            int containerW,
            int containerH,
            int videoW,
            int videoH) {
        if (mode == MODE_TRACKPAD && !phoneTarget) {
            handleTrackpadTouch(actionMasked, pointerCount, x0, y0, x1, y1, containerW, containerH);
        } else {
            handleDirectTouch(actionMasked, pointerCount, x0, y0, x1, y1, containerW, containerH, videoW, videoH);
        }
    }

    private void handleDirectTouch(
            int actionMasked,
            int pointerCount,
            float x0,
            float y0,
            float x1,
            float y1,
            int containerW,
            int containerH,
            int videoW,
            int videoH) {
        switch (actionMasked) {
            case ACTION_DOWN: {
                cancelLongPress();
                int[] norm = RemoteViewportMath.zoomedTouchToNormalized(
                        x0, y0, containerW, containerH, videoW, videoH, scale, panX, panY, fitMode);
                if (norm == null) {
                    state = State.GESTURE_DONE;
                    return;
                }
                activeGestureEpoch++;
                state = State.DIRECT_PENDING;
                downX = x0;
                downY = y0;
                downNormX = norm[0];
                downNormY = norm[1];
                lastNormX = norm[0];
                lastNormY = norm[1];
                final int epoch = activeGestureEpoch;
                longPressToken = scheduler.schedule(LONG_PRESS_MS, () -> {
                    if (state == State.DIRECT_PENDING && activeGestureEpoch == epoch) {
                        state = State.GESTURE_DONE;
                        longPressToken = null;
                        consumeOneShotIfSet();
                        if (phoneTarget) {
                            sink.sendPhoneTap(downNormX, downNormY, true);
                        } else {
                            sink.sendPointer(downNormX, downNormY);
                            sink.sendButton(BUTTON_RIGHT, true, downNormX, downNormY);
                            sink.sendButton(BUTTON_RIGHT, false, downNormX, downNormY);
                        }
                    }
                });
                break;
            }
            case ACTION_POINTER_DOWN: {
                if (pointerCount >= 2 && state != State.DIRECT_TWO_FINGER_MAYBE_SCROLL && state != State.DIRECT_PINCH_PAN) {
                    cancelLongPress();
                    if (leftPressed) {
                        leftPressed = false;
                        sink.sendButton(BUTTON_LEFT, false, lastNormX, lastNormY);
                    }
                    if (phoneTouchPressed) {
                        phoneTouchPressed = false;
                        sink.sendPhoneTouch(ACTION_CANCEL, lastNormX, lastNormY);
                    }
                    pinchStartDist = hypot(x1 - x0, y1 - y0);
                    lastPinchDist = pinchStartDist;
                    lastMidX = (x0 + x1) * 0.5f;
                    lastMidY = (y0 + y1) * 0.5f;
                    wheelAccum = 0f;
                    state = (scale > 1.03f || fitMode == RemoteViewportMath.FIT_COVER)
                            ? State.DIRECT_PINCH_PAN
                            : State.DIRECT_TWO_FINGER_MAYBE_SCROLL;
                }
                break;
            }
            case ACTION_MOVE: {
                if (state == State.DIRECT_PINCH_PAN && pointerCount >= 2) {
                    applyPinchPan(x0, y0, x1, y1, containerW, containerH, videoW, videoH);
                    return;
                }
                if (state == State.DIRECT_TWO_FINGER_MAYBE_SCROLL && pointerCount >= 2) {
                    float curDist = hypot(x1 - x0, y1 - y0);
                    if (Math.abs(curDist - pinchStartDist) >= PINCH_SLOP_PX && pinchStartDist > 8f) {
                        state = State.DIRECT_PINCH_PAN;
                        lastPinchDist = pinchStartDist;
                        applyPinchPan(x0, y0, x1, y1, containerW, containerH, videoW, videoH);
                        return;
                    }
                    float midX = (x0 + x1) * 0.5f;
                    float midY = (y0 + y1) * 0.5f;
                    float dy = midY - lastMidY;
                    lastMidX = midX;
                    lastMidY = midY;
                    wheelAccum += dy;
                    if (Math.abs(wheelAccum) >= WHEEL_THRESHOLD_PX) {
                        int notches = Math.round(wheelAccum * WHEEL_DELTA_PER_PX);
                        if (notches == 0) {
                            notches = wheelAccum > 0 ? 1 : -1;
                        }
                        wheelAccum = 0f;
                        int[] norm = RemoteViewportMath.zoomedTouchToNormalized(
                                midX, midY, containerW, containerH, videoW, videoH, scale, panX, panY, fitMode);
                        int nx = norm != null ? norm[0] : lastNormX;
                        int ny = norm != null ? norm[1] : lastNormY;
                        sink.sendWheel(notches, nx, ny);
                    }
                    return;
                }
                if (state == State.DIRECT_PENDING) {
                    float dx = x0 - downX;
                    float dy = y0 - downY;
                    if (dx * dx + dy * dy >= TOUCH_SLOP_PX * TOUCH_SLOP_PX) {
                        cancelLongPress();
                        int[] norm = RemoteViewportMath.zoomedTouchToNormalized(
                                x0, y0, containerW, containerH, videoW, videoH, scale, panX, panY, fitMode);
                        if (norm == null) {
                            state = State.GESTURE_DONE;
                            return;
                        }
                        state = State.DIRECT_DRAG;
                        lastNormX = norm[0];
                        lastNormY = norm[1];
                        if (!phoneTarget) {
                            sink.sendPointer(downNormX, downNormY);
                            sink.sendButton(BUTTON_LEFT, true, downNormX, downNormY);
                            leftPressed = true;
                            sink.sendPointer(norm[0], norm[1]);
                        } else if (realtimePhoneTouch) {
                            sink.sendPhoneTouch(ACTION_DOWN, downNormX, downNormY);
                            phoneTouchPressed = true;
                            sink.sendPhoneTouch(ACTION_MOVE, norm[0], norm[1]);
                        }
                    }
                } else if (state == State.DIRECT_DRAG) {
                    int[] norm = RemoteViewportMath.zoomedTouchToNormalized(
                            x0, y0, containerW, containerH, videoW, videoH, scale, panX, panY, fitMode);
                    if (norm != null) {
                        lastNormX = norm[0];
                        lastNormY = norm[1];
                        if (!phoneTarget) {
                            sink.sendPointer(norm[0], norm[1]);
                        } else if (phoneTouchPressed) {
                            sink.sendPhoneTouch(ACTION_MOVE, norm[0], norm[1]);
                        }
                    }
                }
                break;
            }
            case ACTION_POINTER_UP: {
                if ((state == State.DIRECT_TWO_FINGER_MAYBE_SCROLL || state == State.DIRECT_PINCH_PAN) && pointerCount <= 2) {
                    state = State.GESTURE_DONE;
                }
                break;
            }
            case ACTION_UP: {
                cancelLongPress();
                if (state == State.DIRECT_PENDING) {
                    int[] norm = RemoteViewportMath.zoomedTouchToNormalized(
                            x0, y0, containerW, containerH, videoW, videoH, scale, panX, panY, fitMode);
                    int nx = norm != null ? norm[0] : downNormX;
                    int ny = norm != null ? norm[1] : downNormY;
                    if (phoneTarget) {
                        sink.sendPhoneTap(nx, ny, consumeOneShotIfSet());
                    } else {
                        sink.sendPointer(nx, ny);
                        int btn = consumeOneShotIfSet() ? BUTTON_RIGHT : BUTTON_LEFT;
                        sink.sendButton(btn, true, nx, ny);
                        sink.sendButton(btn, false, nx, ny);
                    }
                } else if (state == State.DIRECT_DRAG) {
                    int[] norm = RemoteViewportMath.zoomedTouchToNormalized(
                            x0, y0, containerW, containerH, videoW, videoH, scale, panX, panY, fitMode);
                    if (norm != null) {
                        lastNormX = norm[0];
                        lastNormY = norm[1];
                    }
                    if (phoneTarget) {
                        if (phoneTouchPressed) {
                            phoneTouchPressed = false;
                            sink.sendPhoneTouch(ACTION_UP, lastNormX, lastNormY);
                        } else {
                            sink.sendPhoneSwipe(downNormX, downNormY, lastNormX, lastNormY);
                        }
                    } else {
                        sink.sendPointer(lastNormX, lastNormY);
                        if (leftPressed) {
                            leftPressed = false;
                            sink.sendButton(BUTTON_LEFT, false, lastNormX, lastNormY);
                        }
                    }
                }
                state = State.IDLE;
                break;
            }
            case ACTION_CANCEL: {
                cancelAll();
                break;
            }
            default:
                break;
        }
    }

    private void applyPinchPan(
            float x0, float y0, float x1, float y1, int containerW, int containerH, int videoW, int videoH) {
        float newDist = hypot(x1 - x0, y1 - y0);
        float midX = (x0 + x1) * 0.5f;
        float midY = (y0 + y1) * 0.5f;
        if (lastPinchDist > 4f && newDist > 4f) {
            float targetScale = scale * (newDist / lastPinchDist);
            int[] rect = RemoteViewportMath.computeBaseRect(containerW, containerH, videoW, videoH, fitMode);
            float[] res = RemoteViewportMath.zoomAroundPoint(
                    scale, panX, panY, targetScale, lastMidX, lastMidY, midX, midY,
                    containerW, containerH, rect[2], rect[3]);
            scale = res[0];
            panX = res[1];
            panY = res[2];
            sink.onViewportTransformChanged(scale, panX, panY);
        }
        lastPinchDist = newDist;
        lastMidX = midX;
        lastMidY = midY;
    }

    private void handleTrackpadTouch(
            int actionMasked,
            int pointerCount,
            float x0,
            float y0,
            float x1,
            float y1,
            int containerW,
            int containerH) {
        long now = System.currentTimeMillis();
        switch (actionMasked) {
            case ACTION_DOWN: {
                cancelLongPress();
                activeGestureEpoch++;
                downX = x0;
                downY = y0;
                lastX = x0;
                lastY = y0;
                movedBeyondSlop = false;

                boolean isDoubleTap = (now - lastTapUpMs) <= 260L
                        && hypot(x0 - lastTapUpX, y0 - lastTapUpY) < 48f;
                if (isDoubleTap) {
                    state = State.TRACKPAD_DRAG;
                    sink.sendPointer(cursorNormX, cursorNormY);
                    sink.sendButton(BUTTON_LEFT, true, cursorNormX, cursorNormY);
                    leftPressed = true;
                } else {
                    state = State.TRACKPAD_SINGLE;
                    final int epoch = activeGestureEpoch;
                    longPressToken = scheduler.schedule(LONG_PRESS_MS, () -> {
                        if (state == State.TRACKPAD_SINGLE && !movedBeyondSlop && activeGestureEpoch == epoch) {
                            state = State.TRACKPAD_DRAG;
                            longPressToken = null;
                            sink.sendPointer(cursorNormX, cursorNormY);
                            sink.sendButton(BUTTON_LEFT, true, cursorNormX, cursorNormY);
                            leftPressed = true;
                        }
                    });
                }
                break;
            }
            case ACTION_POINTER_DOWN: {
                if (pointerCount >= 2 && state != State.TRACKPAD_TWO_FINGER) {
                    cancelLongPress();
                    if (leftPressed) {
                        leftPressed = false;
                        sink.sendButton(BUTTON_LEFT, false, cursorNormX, cursorNormY);
                    }
                    state = State.TRACKPAD_TWO_FINGER;
                    twoFingerDownMs = now;
                    twoFingerMoved = false;
                    lastMidY = (y0 + y1) * 0.5f;
                    twoFingerStartMidY = lastMidY;
                    wheelAccum = 0f;
                }
                break;
            }
            case ACTION_MOVE: {
                if (state == State.TRACKPAD_TWO_FINGER && pointerCount >= 2) {
                    float midY = (y0 + y1) * 0.5f;
                    if (Math.abs(midY - twoFingerStartMidY) >= TOUCH_SLOP_PX) {
                        twoFingerMoved = true;
                    }
                    float dy = midY - lastMidY;
                    lastMidY = midY;
                    wheelAccum += dy;
                    if (Math.abs(wheelAccum) >= WHEEL_THRESHOLD_PX) {
                        int notches = Math.round(wheelAccum * WHEEL_DELTA_PER_PX);
                        if (notches == 0) {
                            notches = wheelAccum > 0 ? 1 : -1;
                        }
                        wheelAccum = 0f;
                        sink.sendWheel(notches, cursorNormX, cursorNormY);
                    }
                    return;
                }
                if (state == State.TRACKPAD_SINGLE || state == State.TRACKPAD_DRAG) {
                    if (!movedBeyondSlop && hypot(x0 - downX, y0 - downY) >= TOUCH_SLOP_PX) {
                        movedBeyondSlop = true;
                        cancelLongPress();
                    }
                    float dx = x0 - lastX;
                    float dy = y0 - lastY;
                    lastX = x0;
                    lastY = y0;
                    if (dx != 0f || dy != 0f) {
                        float spanW = Math.max(containerW, 400);
                        float spanH = Math.max(containerH, 400);
                        int nx = Math.round(cursorNormX + (dx / spanW) * 65535f * TRACKPAD_GAIN);
                        int ny = Math.round(cursorNormY + (dy / spanH) * 65535f * TRACKPAD_GAIN);
                        cursorNormX = Math.max(0, Math.min(65535, nx));
                        cursorNormY = Math.max(0, Math.min(65535, ny));
                        sink.sendPointer(cursorNormX, cursorNormY);
                        sink.onVirtualCursorMoved(cursorNormX, cursorNormY);
                    }
                }
                break;
            }
            case ACTION_POINTER_UP: {
                if (state == State.TRACKPAD_TWO_FINGER && pointerCount <= 2) {
                    if (!twoFingerMoved && (now - twoFingerDownMs) < 320L) {
                        sink.sendPointer(cursorNormX, cursorNormY);
                        sink.sendButton(BUTTON_RIGHT, true, cursorNormX, cursorNormY);
                        sink.sendButton(BUTTON_RIGHT, false, cursorNormX, cursorNormY);
                    }
                    state = State.GESTURE_DONE;
                }
                break;
            }
            case ACTION_UP: {
                cancelLongPress();
                if (state == State.TRACKPAD_SINGLE && !movedBeyondSlop) {
                    sink.sendPointer(cursorNormX, cursorNormY);
                    int btn = consumeOneShotIfSet() ? BUTTON_RIGHT : BUTTON_LEFT;
                    sink.sendButton(btn, true, cursorNormX, cursorNormY);
                    sink.sendButton(btn, false, cursorNormX, cursorNormY);
                    lastTapUpMs = now;
                    lastTapUpX = x0;
                    lastTapUpY = y0;
                } else if (state == State.TRACKPAD_DRAG && leftPressed) {
                    leftPressed = false;
                    sink.sendButton(BUTTON_LEFT, false, cursorNormX, cursorNormY);
                }
                state = State.IDLE;
                break;
            }
            case ACTION_CANCEL: {
                cancelAll();
                break;
            }
            default:
                break;
        }
    }

    public void cancelAll() {
        cancelLongPress();
        activeGestureEpoch++;
        boolean wasPressed = leftPressed;
        boolean wasPhonePressed = phoneTouchPressed;
        leftPressed = false;
        phoneTouchPressed = false;
        state = State.IDLE;
        if (wasPressed) {
            sink.sendButton(BUTTON_LEFT, false, lastNormX, lastNormY);
        }
        if (wasPhonePressed) {
            sink.sendPhoneTouch(ACTION_CANCEL, lastNormX, lastNormY);
        }
        sink.sendReset();
    }

    private boolean consumeOneShotIfSet() {
        if (oneShotRightClick) {
            oneShotRightClick = false;
            sink.onOneShotRightClickConsumed();
            return true;
        }
        return false;
    }

    private void cancelLongPress() {
        if (longPressToken != null) {
            scheduler.cancel(longPressToken);
            longPressToken = null;
        }
    }

    private static float hypot(float dx, float dy) {
        return (float) Math.hypot(dx, dy);
    }
}
