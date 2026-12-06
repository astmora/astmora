package ai.astmora.workbench;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.WindowManager;
import android.view.animation.DecelerateInterpolator;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * 克制的上下文意图微助手：
 * 1) 监听剪贴板变化，自动归档至中转站，并在识别到链接/外文/报错/验证码时于锚点旁展示 3.8 秒微提示芯片；
 * 2) 不抢焦点、不弹窗打扰，超时自动消隐；
 * 3) 横屏全屏防误触状态判断。
 */
public final class OverlayContextAssistant {
    public interface ActionListener {
        void onAskAiPrompt(String title, String prompt);
        void onTranslateText(String text);
        void onAnchorPulse();
        int anchorScreenX();
        int anchorScreenY();
        boolean anchorOnLeft();
    }

    private static final long HINT_TTL_MS = 3800L;
    private static final Pattern OTP_PATTERN = Pattern.compile("(?<!\\d)(\\d{4,6})(?!\\d)");

    private final Context context;
    private final WindowManager windowManager;
    private final ActionListener listener;
    private final Handler main = new Handler(Looper.getMainLooper());

    private ClipboardManager clipboardManager;
    private String lastClipSignature = "";
    private long lastClipAtMs;
    private LinearLayout hintChip;
    private final Runnable hideHintRunnable = this::hideHint;

    private final ClipboardManager.OnPrimaryClipChangedListener clipListener = this::onClipboardChanged;

    public OverlayContextAssistant(Context context, WindowManager windowManager, ActionListener listener) {
        this.context = context;
        this.windowManager = windowManager;
        this.listener = listener;
    }

    public void start() {
        clipboardManager = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
        if (clipboardManager != null) {
            try {
                clipboardManager.addPrimaryClipChangedListener(clipListener);
            } catch (Throwable ignored) {}
        }
    }

    public void stop() {
        if (clipboardManager != null) {
            try {
                clipboardManager.removePrimaryClipChangedListener(clipListener);
            } catch (Throwable ignored) {}
        }
        hideHint();
    }

    /**
     * 判断当前是否处于横屏全屏沉浸模式（游戏/全屏视频防打扰）。
     */
    public static boolean isFullscreenLandscapeGuardActive(Context context) {
        if (context == null || !OverlayPreferences.isFullscreenGuardEnabled(context)) {
            return false;
        }
        Configuration cfg = context.getResources().getConfiguration();
        return cfg != null && cfg.orientation == Configuration.ORIENTATION_LANDSCAPE;
    }

    /**
     * 展示克制的单按钮微提示芯片（可用于剪贴板意图或键盘避让态快捷润色）。
     */
    public void showMicroHint(String label, View.OnClickListener onClick) {
        main.post(() -> {
            hideHint();
            if (isFullscreenLandscapeGuardActive(context)) return;

            hintChip = new LinearLayout(context);
            hintChip.setOrientation(LinearLayout.HORIZONTAL);
            hintChip.setGravity(Gravity.CENTER_VERTICAL);
            hintChip.setPadding(dp(11), dp(7), dp(11), dp(7));
            GradientDrawable bg = new GradientDrawable();
            bg.setColor(AstmoraOverlayService.OverlayTheme.surface(context));
            bg.setCornerRadius(dp(18));
            bg.setStroke(dp(1), AstmoraOverlayService.OverlayTheme.brandBright(context));
            hintChip.setBackground(bg);

            TextView tv = new TextView(context);
            tv.setText(label);
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
            tv.setTextSize(12);
            tv.getPaint().setFakeBoldText(true);
            tv.setSingleLine(true);
            hintChip.addView(tv);

            hintChip.setOnClickListener(v -> {
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                hideHint();
                if (onClick != null) onClick.onClick(v);
            });

            int screenW = context.getResources().getDisplayMetrics().widthPixels;
            int screenH = context.getResources().getDisplayMetrics().heightPixels;
            hintChip.measure(
                View.MeasureSpec.makeMeasureSpec(dp(220), View.MeasureSpec.AT_MOST),
                View.MeasureSpec.makeMeasureSpec(dp(44), View.MeasureSpec.AT_MOST)
            );
            int w = Math.max(dp(92), hintChip.getMeasuredWidth());
            int h = Math.max(dp(34), hintChip.getMeasuredHeight());

            boolean onLeft = listener != null && listener.anchorOnLeft();
            int anchorX = listener != null ? listener.anchorScreenX() : (onLeft ? dp(24) : screenW - dp(24));
            int anchorY = listener != null ? listener.anchorScreenY() : screenH / 2;

            int x = onLeft
                ? clamp(anchorX + dp(28), dp(10), screenW - w - dp(10))
                : clamp(anchorX - dp(28) - w, dp(10), screenW - w - dp(10));
            int y = clamp(anchorY - h / 2, dp(42), screenH - h - dp(56));

            WindowManager.LayoutParams params = new WindowManager.LayoutParams(
                w,
                h,
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                    ? WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
                    : WindowManager.LayoutParams.TYPE_PHONE,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                    | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL,
                PixelFormat.TRANSLUCENT
            );
            params.gravity = Gravity.TOP | Gravity.START;
            params.x = x;
            params.y = y;

            try {
                windowManager.addView(hintChip, params);
                hintChip.setAlpha(0f);
                hintChip.setScaleX(0.88f);
                hintChip.setScaleY(0.88f);
                hintChip.animate()
                    .alpha(1f)
                    .scaleX(1f)
                    .scaleY(1f)
                    .setDuration(190L)
                    .setInterpolator(new DecelerateInterpolator())
                    .start();
                if (listener != null) listener.onAnchorPulse();
                main.postDelayed(hideHintRunnable, HINT_TTL_MS);
            } catch (Exception ignored) {
                hintChip = null;
            }
        });
    }

    public void suppressNextClipboard(String text) {
        if (TextUtils.isEmpty(text)) return;
        lastClipSignature = text.trim();
        lastClipAtMs = System.currentTimeMillis();
        hideHint();
    }

    public void hideHint() {
        main.removeCallbacks(hideHintRunnable);
        if (hintChip != null) {
            try {
                hintChip.animate().cancel();
                windowManager.removeView(hintChip);
            } catch (Exception ignored) {}
            hintChip = null;
        }
    }

    private void onClipboardChanged() {
        if (clipboardManager == null || !clipboardManager.hasPrimaryClip()) return;
        ClipData clip = clipboardManager.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) return;
        CharSequence raw = clip.getItemAt(0).coerceToText(context);
        if (raw == null) return;
        String text = raw.toString().trim();
        if (text.isEmpty() || text.length() > 8000) return;

        long now = System.currentTimeMillis();
        if (text.equals(lastClipSignature) && (now - lastClipAtMs) < 3000L) return;
        lastClipSignature = text;
        lastClipAtMs = now;

        // Always archive into Stash for instant access in Edge Dock
        OverlayStashStore.addText(context, text, OverlayStashStore.SOURCE_CLIPBOARD);

        if (!OverlayPreferences.isClipboardHintEnabled(context)) return;

        // Classify intent without interrupting the user
        if (OverlayStashStore.looksLikeUrl(text)) {
            showMicroHint("✦ 总结链接", v -> {
                if (listener != null) {
                    listener.onAskAiPrompt("✦ 链接速读", "请帮我提炼并总结这个链接的核心内容：\n" + text);
                }
            });
            return;
        }

        if (looksLikeOtpMessage(text)) {
            Matcher m = OTP_PATTERN.matcher(text);
            if (m.find()) {
                final String code = m.group(1);
                showMicroHint("📋 复制验证码 " + code, v -> {
                    clipboardManager.setPrimaryClip(ClipData.newPlainText("astmora-otp", code));
                    Toast.makeText(context, "已复制验证码 " + code, Toast.LENGTH_SHORT).show();
                });
                return;
            }
        }

        if (looksLikeForeignText(text)) {
            showMicroHint("✦ 翻译这段话", v -> {
                if (listener != null) listener.onTranslateText(text);
            });
            return;
        }

        if (looksLikeErrorOrCode(text)) {
            showMicroHint("✦ 排查报错", v -> {
                if (listener != null) {
                    listener.onAskAiPrompt("✦ 报错排查", "请帮我分析下面这段日志/代码报错原因并给出修复方案：\n" + text);
                }
            });
            return;
        }

        if (text.length() >= 48) {
            showMicroHint("✦ 问 Astmora", v -> {
                if (listener != null) {
                    listener.onAskAiPrompt("✦ 文本速问", "请帮我总结并解读下面这段内容：\n" + text);
                }
            });
        }
    }

    public static boolean looksLikeForeignText(String text) {
        if (TextUtils.isEmpty(text) || text.length() < 12) return false;
        int latin = 0;
        int cjk = 0;
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')) latin++;
            else if (c >= 0x4E00 && c <= 0x9FFF) cjk++;
        }
        return latin >= 12 && latin > cjk * 3 && text.contains(" ");
    }

    private static boolean looksLikeOtpMessage(String text) {
        return text.length() <= 140 && (text.contains("验证码") || text.contains("校验码") || text.toLowerCase().contains("verification code"));
    }

    private static boolean looksLikeErrorOrCode(String text) {
        return text.contains("Exception")
            || text.contains("Error:")
            || text.contains("Traceback")
            || text.contains("NullPointer")
            || text.contains("at com.")
            || text.contains("at java.");
    }

    public static void openUrlSafely(Context context, String url) {
        if (context == null || TextUtils.isEmpty(url)) return;
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url.trim()));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(intent);
        } catch (Exception error) {
            Toast.makeText(context, "无法打开链接", Toast.LENGTH_SHORT).show();
        }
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
