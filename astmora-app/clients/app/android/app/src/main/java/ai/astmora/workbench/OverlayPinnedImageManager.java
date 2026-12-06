package ai.astmora.workbench;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.util.ArrayList;
import java.util.List;

/**
 * 悬浮贴图（Pin to Screen）管理器。
 * 支持同时钉住最多 3 张屏幕区域截图：拖拽移动、右下角缩放、透明度循环、双击关闭、一键问 AI / 识字 / 传电脑。
 */
public final class OverlayPinnedImageManager {
    private static final int MAX_PINS = 3;
    private static final float[] ALPHA_STEPS = new float[] {1.0f, 0.76f, 0.48f};

    public interface PinCallbacks {
        void onAskAi(Bitmap bitmap);
        void onOcrBitmap(Bitmap bitmap, int centerX, int centerY);
        void onTranslateBitmap(Bitmap bitmap);
        void onRelayDesktop(Bitmap bitmap);
    }

    private static final class PinEntry {
        final FrameLayout root;
        final WindowManager.LayoutParams params;
        final Bitmap bitmap;
        final LinearLayout toolbar;
        final ImageView imageView;
        int alphaIndex;
        long lastTapTime;

        PinEntry(
            FrameLayout root,
            WindowManager.LayoutParams params,
            Bitmap bitmap,
            LinearLayout toolbar,
            ImageView imageView
        ) {
            this.root = root;
            this.params = params;
            this.bitmap = bitmap;
            this.toolbar = toolbar;
            this.imageView = imageView;
        }
    }

    private final Context context;
    private final WindowManager windowManager;
    private final PinCallbacks callbacks;
    private final List<PinEntry> pins = new ArrayList<>();

    public OverlayPinnedImageManager(Context context, WindowManager windowManager, PinCallbacks callbacks) {
        this.context = context;
        this.windowManager = windowManager;
        this.callbacks = callbacks;
    }

    public boolean pinBitmap(Bitmap source, int initialX, int initialY, int screenWidth, int screenHeight) {
        if (source == null || source.isRecycled()) return false;
        Bitmap copy;
        try {
            copy = source.copy(Bitmap.Config.ARGB_8888, false);
        } catch (Throwable error) {
            return false;
        }
        if (copy == null) return false;

        if (pins.size() >= MAX_PINS) {
            dismissPin(pins.get(0));
        }

        float aspect = copy.getWidth() / (float) Math.max(1, copy.getHeight());
        int maxW = Math.round(screenWidth * 0.72f);
        int minW = dp(112);
        int initW = clamp(Math.max(dp(168), Math.min(copy.getWidth(), maxW)), minW, maxW);
        int initH = clamp(Math.round(initW / Math.max(0.25f, aspect)), dp(72), Math.round(screenHeight * 0.56f));

        final FrameLayout root = new FrameLayout(context);
        root.setPadding(dp(3), dp(3), dp(3), dp(3));
        GradientDrawable frameBg = new GradientDrawable();
        frameBg.setColor(AstmoraOverlayService.OverlayTheme.surface(context));
        frameBg.setCornerRadius(dp(14));
        frameBg.setStroke(dp(1), AstmoraOverlayService.OverlayTheme.brandBright(context));
        root.setBackground(frameBg);
        root.setClipToOutline(true);
        root.setElevation(dp(8));

        final ImageView imageView = new ImageView(context);
        imageView.setScaleType(ImageView.ScaleType.FIT_CENTER);
        imageView.setImageBitmap(copy);
        root.addView(imageView, new FrameLayout.LayoutParams(-1, -1));

        // Bottom mini toolbar (toggled on single tap)
        final LinearLayout toolbar = new LinearLayout(context);
        toolbar.setOrientation(LinearLayout.HORIZONTAL);
        toolbar.setGravity(Gravity.CENTER_VERTICAL);
        toolbar.setPadding(dp(6), dp(4), dp(6), dp(4));
        GradientDrawable barBg = new GradientDrawable();
        barBg.setColor(AstmoraOverlayService.OverlayTheme.surface(context));
        barBg.setStroke(dp(1), AstmoraOverlayService.OverlayTheme.border(context));
        barBg.setCornerRadius(dp(14));
        toolbar.setBackground(barBg);
        toolbar.setVisibility(View.VISIBLE);

        FrameLayout.LayoutParams barLp = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        barLp.bottomMargin = dp(6);
        root.addView(toolbar, barLp);

        // Resize handle at bottom-right corner
        TextView resizeHandle = new TextView(context);
        resizeHandle.setText("◢");
        resizeHandle.setTextSize(12);
        resizeHandle.setTextColor(AstmoraOverlayService.OverlayTheme.brandBright(context));
        resizeHandle.setGravity(Gravity.CENTER);
        FrameLayout.LayoutParams handleLp = new FrameLayout.LayoutParams(dp(26), dp(26), Gravity.BOTTOM | Gravity.END);
        root.addView(resizeHandle, handleLp);

        int x = clamp(initialX, dp(8), Math.max(dp(8), screenWidth - initW - dp(8)));
        int y = clamp(initialY, dp(24), Math.max(dp(24), screenHeight - initH - dp(40)));
        final WindowManager.LayoutParams params = new WindowManager.LayoutParams(
            initW,
            initH,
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

        final PinEntry entry = new PinEntry(root, params, copy, toolbar, imageView);

        toolbar.addView(makeBarChip("✦ AI", v -> {
            if (callbacks != null) callbacks.onAskAi(entry.bitmap);
        }));
        toolbar.addView(makeBarChip("T 识字", v -> {
            if (callbacks != null) {
                int cx = entry.params.x + entry.params.width / 2;
                int cy = entry.params.y + entry.params.height / 2;
                callbacks.onOcrBitmap(entry.bitmap, cx, cy);
            }
        }));
        toolbar.addView(makeBarChip("译", v -> {
            if (callbacks != null) callbacks.onTranslateBitmap(entry.bitmap);
        }));
        toolbar.addView(makeBarChip("透明", v -> {
            entry.alphaIndex = (entry.alphaIndex + 1) % ALPHA_STEPS.length;
            entry.root.setAlpha(ALPHA_STEPS[entry.alphaIndex]);
        }));
        toolbar.addView(makeBarChip("💻", v -> {
            if (callbacks != null) callbacks.onRelayDesktop(entry.bitmap);
        }));
        toolbar.addView(makeBarChip("✕", v -> dismissPin(entry)));

        // Drag to move + tap to toggle bar + double-tap to close
        final float[] dragState = new float[5]; // downX, downY, origX, origY, moved
        imageView.setOnTouchListener((v, ev) -> {
            switch (ev.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    dragState[0] = ev.getRawX();
                    dragState[1] = ev.getRawY();
                    dragState[2] = entry.params.x;
                    dragState[3] = entry.params.y;
                    dragState[4] = 0f;
                    return true;
                case MotionEvent.ACTION_MOVE: {
                    float dx = ev.getRawX() - dragState[0];
                    float dy = ev.getRawY() - dragState[1];
                    if (Math.hypot(dx, dy) > dp(6)) {
                        dragState[4] = 1f;
                    }
                    if (dragState[4] > 0f) {
                        entry.params.x = clamp(Math.round(dragState[2] + dx), -entry.params.width / 2, screenWidth - dp(32));
                        entry.params.y = clamp(Math.round(dragState[3] + dy), dp(12), screenHeight - dp(48));
                        updateLayout(entry);
                    }
                    return true;
                }
                case MotionEvent.ACTION_UP:
                    if (dragState[4] == 0f) {
                        long now = System.currentTimeMillis();
                        if (now - entry.lastTapTime < 280L) {
                            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            dismissPin(entry);
                        } else {
                            entry.lastTapTime = now;
                            entry.toolbar.setVisibility(
                                entry.toolbar.getVisibility() == View.VISIBLE ? View.GONE : View.VISIBLE
                            );
                        }
                    }
                    return true;
            }
            return false;
        });

        // Bottom-right corner drag to resize proportionally
        final float[] resizeState = new float[4]; // downX, downY, origW, origH
        resizeHandle.setOnTouchListener((v, ev) -> {
            switch (ev.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    resizeState[0] = ev.getRawX();
                    resizeState[1] = ev.getRawY();
                    resizeState[2] = entry.params.width;
                    resizeState[3] = entry.params.height;
                    return true;
                case MotionEvent.ACTION_MOVE: {
                    float dx = ev.getRawX() - resizeState[0];
                    int nextW = clamp(Math.round(resizeState[2] + dx), dp(96), Math.round(screenWidth * 0.88f));
                    int nextH = clamp(Math.round(nextW / Math.max(0.25f, aspect)), dp(64), Math.round(screenHeight * 0.70f));
                    entry.params.width = nextW;
                    entry.params.height = nextH;
                    updateLayout(entry);
                    return true;
                }
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL:
                    return true;
            }
            return false;
        });

        try {
            windowManager.addView(root, params);
            pins.add(entry);
            Toast.makeText(context, "已钉在屏幕上 · 双击贴图可关闭", Toast.LENGTH_SHORT).show();
            return true;
        } catch (Exception error) {
            if (!copy.isRecycled()) copy.recycle();
            return false;
        }
    }

    public void dismissAll() {
        List<PinEntry> snapshot = new ArrayList<>(pins);
        for (PinEntry entry : snapshot) {
            dismissPin(entry);
        }
    }

    public int activeCount() {
        return pins.size();
    }

    private void dismissPin(PinEntry entry) {
        if (entry == null) return;
        pins.remove(entry);
        try {
            windowManager.removeView(entry.root);
        } catch (Exception ignored) {}
        if (!entry.bitmap.isRecycled()) {
            entry.bitmap.recycle();
        }
    }

    private void updateLayout(PinEntry entry) {
        try {
            windowManager.updateViewLayout(entry.root, entry.params);
        } catch (Exception ignored) {}
    }

    private TextView makeBarChip(String text, View.OnClickListener onClick) {
        TextView tv = new TextView(context);
        tv.setText(text);
        tv.setTextColor(AstmoraOverlayService.OverlayTheme.foreground(context));
        tv.setTextSize(11);
        tv.setPadding(dp(7), dp(3), dp(7), dp(3));
        tv.setOnClickListener(onClick);
        return tv;
    }

    private int dp(int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    private static int clamp(int value, int min, int max) {
        if (value < min) return min;
        if (value > max) return max;
        return value;
    }
}
