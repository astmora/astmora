package ai.astmora.workbench;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.Layout;
import android.text.StaticLayout;
import android.text.TextPaint;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowManager;
import android.view.animation.PathInterpolator;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/**
 * 悬浮翻译专用控制器（OverlayTranslationController）。
 * 支持双模态无缝切换：
 * 1. 「▣ 画面贴译（原位覆盖）」：端侧 ML Kit 极速提取屏幕/框选区块坐标 + 流式编号批译，直接把译文贴在原外文位置，点任意色块可查原文/炸词/复制；
 * 2. 「▤ 双语卡片（精选译读）」：可自由拖动半透毛玻璃卡片，支持切换目标语言（自动中↔英 / 中文 / English / 日语 / 语法精讲）、折叠原文、一键双语复制、炸词与追问。
 */
public final class OverlayTranslationController {
    public interface HostCallbacks {
        void prepareForScreenCapture(Runnable readyAction);
        void restoreAfterScreenCapture();
        void onOpenSelectionSheet(String text);
        void onAskAiFollowUp(String title, String prompt);
        void onDismissed();
    }

    public static final class TranslationBlock {
        public final Rect screenBounds;
        public final String sourceText;
        public String translatedText = "";

        public TranslationBlock(Rect screenBounds, String sourceText) {
            this.screenBounds = new Rect(screenBounds);
            this.sourceText = sourceText == null ? "" : sourceText.trim();
        }
    }

    private static final String[] LANG_MODES = new String[] {
        "auto", "zh", "en", "ja", "explain"
    };
    private static final String[] LANG_LABELS = new String[] {
        "自动中↔英", "译中文", "译 English", "译日本語", "词汇语法精讲"
    };

    private final Context context;
    private final WindowManager windowManager;
    private final HostCallbacks host;
    private final Handler main = new Handler(Looper.getMainLooper());

    private FrameLayout rootHost;
    private WindowManager.LayoutParams rootParams;
    private boolean arOverlayMode;
    private int langModeIndex = 0;

    private final List<TranslationBlock> blocks = new ArrayList<>();
    private String fullSourceText = "";
    private String latestCardAnswer = "";
    private boolean sourceExpanded = false;
    private int inspectedBlockIndex = -1;

    private ArBlocksCanvasView arCanvasView;
    private LinearLayout arInspectorCard;
    private TextView arStatusChip;
    private TextView arLangChip;

    private TextView cardStatusView;
    private TextView cardSourceToggle;
    private TextView cardSourceBody;
    private TextView cardAnswerView;
    private ScrollView cardAnswerScroll;
    private final List<TextView> cardLangChips = new ArrayList<>();

    private OverlayAgentClient.ActiveCall activeCall;

    public OverlayTranslationController(Context context, WindowManager windowManager, HostCallbacks host) {
        this.context = context;
        this.windowManager = windowManager;
        this.host = host;
    }

    public boolean isShowing() {
        return rootHost != null;
    }

    public Rect currentWindowBounds(int statusBarTop) {
        if (rootHost == null || rootParams == null) return null;
        if (arOverlayMode) {
            int sw = context.getResources().getDisplayMetrics().widthPixels;
            int sh = context.getResources().getDisplayMetrics().heightPixels;
            return new Rect(0, 0, sw, sh);
        }
        int w = rootParams.width > 0 ? rootParams.width : rootHost.getWidth();
        int h = rootHost.getHeight() > 0 ? rootHost.getHeight() : rootHost.getMeasuredHeight();
        if (w <= 0 || h <= 0) return null;
        int sw = context.getResources().getDisplayMetrics().widthPixels;
        int sh = context.getResources().getDisplayMetrics().heightPixels;
        int left = (sw - w) / 2 + rootParams.x;
        int top = sh - rootParams.y - h;
        return new Rect(left, Math.max(statusBarTop, top), left + w, top + h);
    }

    /**
     * 全屏或选区实景翻译（先端侧 ML Kit 提取区块，多区块默认进入「画面贴译」，单段或无坐标自动打开「双语卡片」）。
     */
    public void translateScreenOrRegion(final Rect optionalScreenRegion) {
        dismiss();
        Toast.makeText(
            context,
            optionalScreenRegion == null ? "正在识别当前屏幕文字…" : "正在识别选区文字…",
            Toast.LENGTH_SHORT
        ).show();

        Runnable doCapture = () -> AstmoraAccessibilityService.recognizeRegion(
            optionalScreenRegion,
            new AstmoraAccessibilityService.Completion() {
                @Override
                public void accept(JSONObject result) {
                    if (host != null) host.restoreAfterScreenCapture();
                    handleOcrTranslationResult(result, optionalScreenRegion);
                }

                @Override
                public void reject(String code) {
                    if (host != null) host.restoreAfterScreenCapture();
                    Toast.makeText(context, "屏幕识字不可用 (" + code + ")，请确认无障碍已开启", Toast.LENGTH_SHORT).show();
                }
            }
        );

        if (host != null) {
            host.prepareForScreenCapture(doCapture);
        } else {
            main.postDelayed(doCapture, 60L);
        }
    }

    /**
     * 直接对已有位图（如悬浮贴图）做识别并打开翻译卡片。
     */
    public void translateBitmap(android.graphics.Bitmap bitmap) {
        if (bitmap == null || bitmap.isRecycled()) return;
        dismiss();
        Toast.makeText(context, "正在识别贴图文字…", Toast.LENGTH_SHORT).show();
        AstmoraAccessibilityService.recognizeBitmap(bitmap, new AstmoraAccessibilityService.Completion() {
            @Override
            public void accept(JSONObject result) {
                String text = result == null ? "" : result.optString("text", "").trim();
                if (text.isEmpty()) {
                    Toast.makeText(context, "贴图中未识别到文字", Toast.LENGTH_SHORT).show();
                    return;
                }
                openTextTranslation(text, "贴图翻译");
            }

            @Override
            public void reject(String code) {
                Toast.makeText(context, "贴图文字识别失败", Toast.LENGTH_SHORT).show();
            }
        });
    }

    /**
     * 对纯文本（划词、剪贴板、通知）打开双语对照翻译卡。
     */
    public void openTextTranslation(String text, String label) {
        dismiss();
        String cleaned = text == null ? "" : text.trim();
        if (cleaned.isEmpty()) {
            Toast.makeText(context, "没有可翻译的文字", Toast.LENGTH_SHORT).show();
            return;
        }
        this.blocks.clear();
        this.fullSourceText = cleaned;
        this.latestCardAnswer = "";
        this.sourceExpanded = false;
        this.langModeIndex = 0; // 自动中↔英
        showCardModeWindow();
        startCardTranslationStream();
    }

    public void dismiss() {
        cancelActiveCall();
        if (rootHost != null) {
            try {
                windowManager.removeView(rootHost);
            } catch (Exception ignored) {}
            rootHost = null;
        }
        rootParams = null;
        arCanvasView = null;
        arInspectorCard = null;
        arStatusChip = null;
        arLangChip = null;
        cardStatusView = null;
        cardSourceToggle = null;
        cardSourceBody = null;
        cardAnswerView = null;
        cardAnswerScroll = null;
        cardLangChips.clear();
        inspectedBlockIndex = -1;
        if (host != null) host.onDismissed();
    }

    private void handleOcrTranslationResult(JSONObject ocrJson, Rect optionalRegion) {
        int offsetX = optionalRegion != null ? Math.max(0, optionalRegion.left) : 0;
        int offsetY = optionalRegion != null ? Math.max(0, optionalRegion.top) : 0;
        int statusBarH = statusBarHeight();

        List<TranslationBlock> extracted = extractMergedBlocks(ocrJson, offsetX, offsetY, statusBarH);
        String rawJoined = ocrJson == null ? "" : ocrJson.optString("text", "").trim();
        if (extracted.isEmpty() && rawJoined.isEmpty()) {
            Toast.makeText(context, "当前画面未识别到可翻译文字", Toast.LENGTH_SHORT).show();
            return;
        }

        this.blocks.clear();
        this.blocks.addAll(extracted);
        StringBuilder sb = new StringBuilder();
        for (TranslationBlock b : blocks) {
            if (sb.length() > 0) sb.append("\n\n");
            sb.append(b.sourceText);
        }
        this.fullSourceText = sb.length() > 0 ? sb.toString() : rawJoined;
        this.latestCardAnswer = "";
        this.sourceExpanded = false;
        // 实景翻译默认「译中文」（若主要已是中文则自动切「自动中↔英」）
        this.langModeIndex = looksMostlyChinese(fullSourceText) ? 0 : 1;

        if (!blocks.isEmpty()) {
            showArOverlayWindow();
            startArBatchTranslationStream();
        } else {
            showCardModeWindow();
            startCardTranslationStream();
        }
    }

    // =========================================================
    // 模式 1：▣ 画面贴译（AR 原位覆盖图层）
    // =========================================================

    private void showArOverlayWindow() {
        removeWindowOnly();
        arOverlayMode = true;
        inspectedBlockIndex = -1;
        int sw = context.getResources().getDisplayMetrics().widthPixels;
        int sh = context.getResources().getDisplayMetrics().heightPixels;

        rootHost = new FrameLayout(context) {
            @Override
            public boolean dispatchKeyEvent(KeyEvent event) {
                if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
                    dismiss();
                    return true;
                }
                return super.dispatchKeyEvent(event);
            }
        };
        rootHost.setBackgroundColor(Color.argb(48, 0, 0, 0));
        rootHost.setFocusableInTouchMode(true);

        arCanvasView = new ArBlocksCanvasView(context);
        rootHost.addView(arCanvasView, new FrameLayout.LayoutParams(-1, -1));

        // 顶部悬浮控制胶囊条：▣ 贴译 | ▤ 卡片 · 目标语言 · 复制全文 · ✕
        LinearLayout topBar = new LinearLayout(context);
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        topBar.setPadding(dp(8), dp(6), dp(8), dp(6));
        topBar.setBackground(AstmoraOverlayService.OverlayTheme.card(context, dp(20), dp(1), true));
        topBar.setElevation(dp(10));

        TextView arTab = makePill("▣ 贴译", true);
        LinearLayout.LayoutParams arLp = new LinearLayout.LayoutParams(-2, -2);
        arLp.rightMargin = dp(4);
        topBar.addView(arTab, arLp);

        TextView cardTab = makePill("▤ 卡片", false);
        cardTab.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            switchArToCardMode();
        });
        LinearLayout.LayoutParams cardLp = new LinearLayout.LayoutParams(-2, -2);
        cardLp.rightMargin = dp(6);
        topBar.addView(cardTab, cardLp);

        arLangChip = makePill(LANG_LABELS[langModeIndex] + " ▾", false);
        arLangChip.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            langModeIndex = (langModeIndex + 1) % 4; // auto / zh / en / ja
            arLangChip.setText(LANG_LABELS[langModeIndex] + " ▾");
            for (TranslationBlock b : blocks) b.translatedText = "";
            if (arCanvasView != null) arCanvasView.invalidate();
            startArBatchTranslationStream();
        });
        LinearLayout.LayoutParams langLp = new LinearLayout.LayoutParams(-2, -2);
        langLp.rightMargin = dp(6);
        topBar.addView(arLangChip, langLp);

        arStatusChip = new TextView(context);
        arStatusChip.setText("译中…");
        arStatusChip.setTextSize(11f);
        arStatusChip.setTextColor(AstmoraOverlayService.OverlayTheme.brandBright(context));
        LinearLayout.LayoutParams stLp = new LinearLayout.LayoutParams(-2, -2);
        stLp.rightMargin = dp(6);
        topBar.addView(arStatusChip, stLp);

        TextView copyAllBtn = makePill("复制", false);
        copyAllBtn.setOnClickListener(v -> {
            copyText(collectAllTranslatedOrSource(), "已复制整屏译文");
        });
        LinearLayout.LayoutParams cpLp = new LinearLayout.LayoutParams(-2, -2);
        cpLp.rightMargin = dp(5);
        topBar.addView(copyAllBtn, cpLp);

        TextView closeBtn = makePill("✕", false);
        closeBtn.setOnClickListener(v -> dismiss());
        topBar.addView(closeBtn);

        FrameLayout.LayoutParams barParams = new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        barParams.topMargin = dp(14);
        rootHost.addView(topBar, barParams);

        // 底部点选区块详情小卡（默认隐藏，点任意贴译块弹出原文+译文+炸词）
        arInspectorCard = new LinearLayout(context);
        arInspectorCard.setOrientation(LinearLayout.VERTICAL);
        arInspectorCard.setPadding(dp(12), dp(10), dp(12), dp(10));
        arInspectorCard.setBackground(AstmoraOverlayService.OverlayTheme.card(context, dp(18), dp(1), true));
        arInspectorCard.setVisibility(View.GONE);
        arInspectorCard.setClickable(true);
        FrameLayout.LayoutParams inspLp = new FrameLayout.LayoutParams(
            Math.min(dp(348), sw - dp(24)),
            -2,
            Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL
        );
        inspLp.bottomMargin = dp(32);
        rootHost.addView(arInspectorCard, inspLp);

        rootParams = new WindowManager.LayoutParams(
            sw,
            sh,
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
                : WindowManager.LayoutParams.TYPE_PHONE,
            WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT
        );
        rootParams.gravity = Gravity.TOP | Gravity.START;
        try {
            windowManager.addView(rootHost, rootParams);
            rootHost.requestFocus();
        } catch (Exception ignored) {
            rootHost = null;
        }
    }

    private void switchArToCardMode() {
        cancelActiveCall();
        String existing = collectOnlyTranslatedJoined();
        showCardModeWindow();
        if (!existing.isEmpty()) {
            latestCardAnswer = existing;
            if (cardAnswerView != null) {
                cardAnswerView.setText(OverlayMarkdownRenderer.render(context, existing));
            }
            if (cardStatusView != null) {
                cardStatusView.setText("已从画面贴译切至双语卡片 · 共 " + blocks.size() + " 段");
            }
        } else {
            startCardTranslationStream();
        }
    }

    private void startArBatchTranslationStream() {
        cancelActiveCall();
        if (blocks.isEmpty()) return;
        if (arStatusChip != null) arStatusChip.setText("译中 0/" + blocks.size());

        StringBuilder prompt = new StringBuilder();
        prompt.append("请将以下带编号的屏幕文本块逐段翻译为")
            .append(targetLanguageInstruction(LANG_MODES[langModeIndex]))
            .append("。\n严格保持编号格式 `[1] 译文`、`[2] 译文`，每段一行，不要添加额外开场白或解释，专有名词/按钮词保持简洁地道：\n\n");
        for (int i = 0; i < blocks.size(); i++) {
            prompt.append('[').append(i + 1).append("] ")
                .append(blocks.get(i).sourceText.replace('\n', ' '))
                .append('\n');
        }

        String agent = OverlayPreferences.quickAskAgent(context);
        activeCall = OverlayAgentClient.streamChat(
            context,
            agent,
            OverlayAgentClient.OVERLAY_SESSION_AUTO,
            prompt.toString(),
            null,
            null,
            new OverlayAgentClient.StreamCallback() {
                @Override
                public void onStatus(String status) {}

                @Override
                public void onDelta(String fullAnswer) {
                    applyParsedArTranslations(fullAnswer, false);
                }

                @Override
                public void onDone(String finalAnswer) {
                    activeCall = null;
                    applyParsedArTranslations(finalAnswer, true);
                }

                @Override
                public void onError(String message) {
                    activeCall = null;
                    if (arStatusChip != null) arStatusChip.setText("失败");
                    Toast.makeText(context, message, Toast.LENGTH_SHORT).show();
                }
            }
        );
    }

    private void applyParsedArTranslations(String rawAnswer, boolean finished) {
        Map<Integer, String> parsed = OverlayMarkdownRenderer.parseNumberedBlocks(rawAnswer, blocks.size());
        int filled = 0;
        for (int i = 0; i < blocks.size(); i++) {
            String val = parsed.get(i + 1);
            if (!TextUtils.isEmpty(val)) {
                blocks.get(i).translatedText = val;
                filled++;
            }
        }
        // 单区块若模型未带 [1] 前缀，直接兜底填入整段回答
        if (filled == 0 && blocks.size() == 1 && !TextUtils.isEmpty(rawAnswer)) {
            blocks.get(0).translatedText = OverlayMarkdownRenderer.stripMarkdown(rawAnswer);
            filled = 1;
        }
        if (arStatusChip != null) {
            arStatusChip.setText(finished ? ("点色块查原文 (" + filled + "处)") : ("译中 " + filled + "/" + blocks.size()));
        }
        if (arCanvasView != null) arCanvasView.invalidate();
        if (inspectedBlockIndex >= 0 && inspectedBlockIndex < blocks.size()) {
            showBlockInspector(inspectedBlockIndex);
        }
    }

    private void showBlockInspector(final int index) {
        if (arInspectorCard == null || index < 0 || index >= blocks.size()) return;
        inspectedBlockIndex = index;
        final TranslationBlock b = blocks.get(index);
        arInspectorCard.removeAllViews();
        arInspectorCard.setVisibility(View.VISIBLE);

        TextView srcTv = new TextView(context);
        srcTv.setText("原文：" + b.sourceText);
        srcTv.setTextSize(11.5f);
        srcTv.setMaxLines(3);
        srcTv.setEllipsize(TextUtils.TruncateAt.END);
        srcTv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
        arInspectorCard.addView(srcTv);

        TextView dstTv = new TextView(context);
        dstTv.setText(TextUtils.isEmpty(b.translatedText) ? "正在翻译该区块…" : b.translatedText);
        dstTv.setTextSize(13.5f);
        dstTv.setLineSpacing(dp(2), 1.12f);
        dstTv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        LinearLayout.LayoutParams dstLp = new LinearLayout.LayoutParams(-1, -2);
        dstLp.topMargin = dp(4);
        arInspectorCard.addView(dstTv, dstLp);

        LinearLayout acts = new LinearLayout(context);
        acts.setOrientation(LinearLayout.HORIZONTAL);
        acts.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams actsLp = new LinearLayout.LayoutParams(-1, -2);
        actsLp.topMargin = dp(8);

        TextView cpDst = makePill("复制译文", true);
        cpDst.setOnClickListener(v -> copyText(
            TextUtils.isEmpty(b.translatedText) ? b.sourceText : b.translatedText,
            "已复制该段译文"
        ));
        LinearLayout.LayoutParams p1 = new LinearLayout.LayoutParams(-2, -2);
        p1.rightMargin = dp(6);
        acts.addView(cpDst, p1);

        TextView burstSrc = makePill("🔍 炸词原文", false);
        burstSrc.setOnClickListener(v -> {
            String target = b.sourceText;
            dismiss();
            if (host != null) host.onOpenSelectionSheet(target);
        });
        LinearLayout.LayoutParams p2 = new LinearLayout.LayoutParams(-2, -2);
        p2.rightMargin = dp(6);
        acts.addView(burstSrc, p2);

        TextView askBtn = makePill("✦ 拆解语法", false);
        askBtn.setOnClickListener(v -> {
            String target = b.sourceText;
            dismiss();
            if (host != null) {
                host.onAskAiFollowUp("✦ 词句精讲", "请翻译并拆解这句话中的重点词汇与语法结构：\n" + target);
            }
        });
        LinearLayout.LayoutParams p3 = new LinearLayout.LayoutParams(-2, -2);
        p3.rightMargin = dp(6);
        acts.addView(askBtn, p3);

        View sp = new View(context);
        acts.addView(sp, new LinearLayout.LayoutParams(0, 1, 1f));

        TextView hideBtn = makePill("收起", false);
        hideBtn.setOnClickListener(v -> {
            inspectedBlockIndex = -1;
            arInspectorCard.setVisibility(View.GONE);
            if (arCanvasView != null) arCanvasView.invalidate();
        });
        acts.addView(hideBtn);

        arInspectorCard.addView(acts, actsLp);
        if (arCanvasView != null) arCanvasView.invalidate();
    }

    // =========================================================
    // 模式 2：▤ 双语对照卡片（精选译读与划词翻译）
    // =========================================================

    private void showCardModeWindow() {
        removeWindowOnly();
        arOverlayMode = false;
        final int sw = context.getResources().getDisplayMetrics().widthPixels;
        final int sh = context.getResources().getDisplayMetrics().heightPixels;
        final int cardWidth = Math.min(dp(356), sw - dp(20));

        rootHost = new FrameLayout(context) {
            @Override
            public boolean dispatchKeyEvent(KeyEvent event) {
                if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
                    dismiss();
                    return true;
                }
                return super.dispatchKeyEvent(event);
            }

            @Override
            public boolean onTouchEvent(MotionEvent event) {
                if (event.getActionMasked() == MotionEvent.ACTION_OUTSIDE) {
                    dismiss();
                    return true;
                }
                return super.onTouchEvent(event);
            }
        };
        rootHost.setBackgroundColor(Color.TRANSPARENT);

        LinearLayout card = new LinearLayout(context);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setPadding(dp(12), dp(8), dp(12), dp(12));
        card.setBackground(AstmoraOverlayService.OverlayTheme.card(context, dp(22), dp(1), true));
        card.setClipToOutline(true);
        card.setClickable(true);

        // 1) Top Grab Handle
        FrameLayout dragZone = new FrameLayout(context);
        dragZone.setPadding(0, dp(2), 0, dp(6));
        View bar = new View(context);
        GradientDrawable barBg = new GradientDrawable();
        barBg.setCornerRadius(dp(3));
        barBg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
            ? Color.argb(90, 255, 255, 255)
            : Color.argb(72, 24, 28, 27));
        bar.setBackground(barBg);
        dragZone.addView(bar, new FrameLayout.LayoutParams(dp(36), dp(4), Gravity.CENTER));
        card.addView(dragZone, new LinearLayout.LayoutParams(-1, -2));

        // 2) Header Row
        LinearLayout header = new LinearLayout(context);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        TextView titleView = new TextView(context);
        titleView.setText("译 Astmora 精译");
        titleView.setTextSize(13.5f);
        titleView.getPaint().setFakeBoldText(true);
        titleView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        header.addView(titleView, new LinearLayout.LayoutParams(0, -2, 1f));

        if (!blocks.isEmpty()) {
            TextView backToAr = makePill("▣ 画面贴译", false);
            backToAr.setOnClickListener(v -> {
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                showArOverlayWindow();
                boolean anyMissing = false;
                for (TranslationBlock b : blocks) {
                    if (TextUtils.isEmpty(b.translatedText)) {
                        anyMissing = true;
                        break;
                    }
                }
                if (anyMissing) {
                    startArBatchTranslationStream();
                } else if (arStatusChip != null) {
                    arStatusChip.setText("点色块查原文 (" + blocks.size() + "处)");
                }
            });
            LinearLayout.LayoutParams arLp = new LinearLayout.LayoutParams(-2, -2);
            arLp.rightMargin = dp(6);
            header.addView(backToAr, arLp);
        }

        TextView closeBtn = makePill("✕", false);
        closeBtn.setOnClickListener(v -> dismiss());
        header.addView(closeBtn);
        card.addView(header, new LinearLayout.LayoutParams(-1, -2));

        attachCardDrag(dragZone, sh);
        attachCardDrag(titleView, sh);

        // 3) Language & Mode Selector Strip
        HorizontalScrollView langScroll = new HorizontalScrollView(context);
        langScroll.setHorizontalScrollBarEnabled(false);
        LinearLayout langRow = new LinearLayout(context);
        langRow.setOrientation(LinearLayout.HORIZONTAL);
        cardLangChips.clear();
        for (int i = 0; i < LANG_MODES.length; i++) {
            final int idx = i;
            TextView chip = makePill(LANG_LABELS[i], i == langModeIndex);
            chip.setOnClickListener(v -> {
                if (langModeIndex == idx && !TextUtils.isEmpty(latestCardAnswer)) return;
                langModeIndex = idx;
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                refreshCardLangChipStyles();
                startCardTranslationStream();
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2);
            if (i < LANG_MODES.length - 1) lp.rightMargin = dp(6);
            langRow.addView(chip, lp);
            cardLangChips.add(chip);
        }
        langScroll.addView(langRow);
        LinearLayout.LayoutParams langScrollLp = new LinearLayout.LayoutParams(-1, -2);
        langScrollLp.topMargin = dp(8);
        card.addView(langScroll, langScrollLp);

        // 4) Collapsible Source Preview Box
        LinearLayout srcWrap = new LinearLayout(context);
        srcWrap.setOrientation(LinearLayout.VERTICAL);
        srcWrap.setPadding(dp(10), dp(7), dp(10), dp(7));
        GradientDrawable srcBg = new GradientDrawable();
        srcBg.setCornerRadius(dp(12));
        srcBg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
            ? Color.argb(30, 255, 255, 255)
            : Color.argb(120, 240, 243, 242));
        srcWrap.setBackground(srcBg);

        cardSourceToggle = new TextView(context);
        cardSourceToggle.setText("原文 (" + fullSourceText.length() + " 字) · 点此展开 ▾");
        cardSourceToggle.setTextSize(10.5f);
        cardSourceToggle.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
        srcWrap.addView(cardSourceToggle);

        cardSourceBody = new TextView(context);
        cardSourceBody.setText(fullSourceText);
        cardSourceBody.setTextSize(12f);
        cardSourceBody.setMaxLines(2);
        cardSourceBody.setEllipsize(TextUtils.TruncateAt.END);
        cardSourceBody.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
        LinearLayout.LayoutParams sbLp = new LinearLayout.LayoutParams(-1, -2);
        sbLp.topMargin = dp(2);
        srcWrap.addView(cardSourceBody, sbLp);

        srcWrap.setOnClickListener(v -> {
            sourceExpanded = !sourceExpanded;
            cardSourceBody.setMaxLines(sourceExpanded ? 8 : 2);
            cardSourceToggle.setText("原文 (" + fullSourceText.length() + " 字) · "
                + (sourceExpanded ? "收起 ▴" : "点此展开 ▾"));
        });
        LinearLayout.LayoutParams srcWrapLp = new LinearLayout.LayoutParams(-1, -2);
        srcWrapLp.topMargin = dp(8);
        card.addView(srcWrap, srcWrapLp);

        // 5) Status + Streaming Translation Scroll
        cardStatusView = new TextView(context);
        cardStatusView.setText("准备翻译…");
        cardStatusView.setTextSize(11f);
        cardStatusView.setTextColor(AstmoraOverlayService.OverlayTheme.brandBright(context));
        LinearLayout.LayoutParams stLp = new LinearLayout.LayoutParams(-1, -2);
        stLp.topMargin = dp(8);
        card.addView(cardStatusView, stLp);

        cardAnswerScroll = new ScrollView(context);
        cardAnswerView = new TextView(context);
        cardAnswerView.setTextSize(14f);
        cardAnswerView.setLineSpacing(dp(2.5f), 1.16f);
        cardAnswerView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        cardAnswerScroll.addView(cardAnswerView, new ScrollView.LayoutParams(-1, -2));
        LinearLayout.LayoutParams ansLp = new LinearLayout.LayoutParams(-1, Math.min(dp(210), sh / 3));
        ansLp.topMargin = dp(4);
        card.addView(cardAnswerScroll, ansLp);

        // 6) Bottom Action Row: 复制译文 | 双语复制 | 🔍 炸词 | ✦ 追问 | 📥 中转
        LinearLayout actions = new LinearLayout(context);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        actions.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams actLp = new LinearLayout.LayoutParams(-1, -2);
        actLp.topMargin = dp(10);

        TextView copyTransBtn = makePill("📋 复制译文", true);
        copyTransBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestCardAnswer)) return;
            copyText(OverlayMarkdownRenderer.stripMarkdown(latestCardAnswer), "已复制译文");
        });

        TextView copyBiBtn = makePill("双语", false);
        copyBiBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestCardAnswer)) return;
            String bi = fullSourceText + "\n\n" + OverlayMarkdownRenderer.stripMarkdown(latestCardAnswer);
            copyText(bi, "已复制原文+译文");
        });

        TextView burstBtn = makePill("🔍 炸词", false);
        burstBtn.setOnClickListener(v -> {
            String target = !TextUtils.isEmpty(latestCardAnswer)
                ? (OverlayMarkdownRenderer.stripMarkdown(latestCardAnswer) + "\n" + fullSourceText)
                : fullSourceText;
            dismiss();
            if (host != null) host.onOpenSelectionSheet(target);
        });

        TextView askBtn = makePill("✦ 追问", false);
        askBtn.setOnClickListener(v -> {
            String src = fullSourceText;
            dismiss();
            if (host != null) {
                host.onAskAiFollowUp("✦ 译文追问", "针对以下原文，请帮我进一步解答：\n" + src);
            }
        });

        TextView stashBtn = makePill("📥 中转", false);
        stashBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestCardAnswer)) return;
            String bi = OverlayMarkdownRenderer.stripMarkdown(latestCardAnswer) + "\n---\n" + fullSourceText;
            OverlayStashStore.addText(context, bi, OverlayStashStore.SOURCE_AI);
            Toast.makeText(context, "已存入中转站", Toast.LENGTH_SHORT).show();
        });

        addActionChip(actions, copyTransBtn, dp(5));
        addActionChip(actions, copyBiBtn, dp(5));
        addActionChip(actions, burstBtn, dp(5));
        addActionChip(actions, askBtn, dp(5));
        actions.addView(stashBtn);

        card.addView(actions, actLp);
        rootHost.addView(card, new FrameLayout.LayoutParams(cardWidth, -2));

        rootParams = new WindowManager.LayoutParams(
            cardWidth,
            WindowManager.LayoutParams.WRAP_CONTENT,
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
                : WindowManager.LayoutParams.TYPE_PHONE,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                | WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH,
            PixelFormat.TRANSLUCENT
        );
        rootParams.gravity = Gravity.CENTER_HORIZONTAL | Gravity.BOTTOM;
        rootParams.y = dp(72);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            try {
                rootParams.flags |= WindowManager.LayoutParams.FLAG_BLUR_BEHIND;
                rootParams.setBlurBehindRadius(dp(24));
            } catch (Throwable ignored) {}
        }

        try {
            windowManager.addView(rootHost, rootParams);
            card.setTranslationY(dp(22));
            card.setAlpha(0f);
            card.animate()
                .translationY(0f)
                .alpha(1f)
                .setDuration(210L)
                .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f))
                .start();
        } catch (Exception ignored) {
            rootHost = null;
        }
    }

    private void startCardTranslationStream() {
        cancelActiveCall();
        latestCardAnswer = "";
        String mode = LANG_MODES[langModeIndex];
        String prompt;
        if ("explain".equals(mode)) {
            prompt = "请先给出下面这段内容的地道中文译文，随后用精炼要点拆解其中的核心词汇、习惯搭配与关键语法（排版清晰紧凑）：\n\n" + fullSourceText;
        } else {
            prompt = "请将以下内容精准、自然、地道地翻译为"
                + targetLanguageInstruction(mode)
                + "。直接输出译文（保持原有段落层次，若是单个单词或短语可附简明词性与常见搭配，不要多余寒暄）：\n\n"
                + fullSourceText;
        }
        if (cardAnswerView != null) {
            cardAnswerView.setTextIsSelectable(false);
            cardAnswerView.setText("正在翻译…");
        }
        if (cardStatusView != null) {
            cardStatusView.setText("正在极速流式翻译…");
        }

        String agent = OverlayPreferences.quickAskAgent(context);
        activeCall = OverlayAgentClient.streamChat(
            context,
            agent,
            OverlayAgentClient.OVERLAY_SESSION_AUTO,
            prompt,
            null,
            null,
            new OverlayAgentClient.StreamCallback() {
                @Override
                public void onStatus(String status) {
                    if (cardStatusView != null) cardStatusView.setText(status);
                }

                @Override
                public void onDelta(String fullAnswer) {
                    latestCardAnswer = fullAnswer;
                    if (cardAnswerView != null) {
                        cardAnswerView.setText(OverlayMarkdownRenderer.render(context, fullAnswer));
                    }
                }

                @Override
                public void onDone(String finalAnswer) {
                    activeCall = null;
                    latestCardAnswer = finalAnswer;
                    if (cardStatusView != null) {
                        cardStatusView.setText("✓ 翻译完成 · 长按译文可自由选字");
                    }
                    if (cardAnswerView != null) {
                        cardAnswerView.setText(OverlayMarkdownRenderer.render(context, finalAnswer));
                        cardAnswerView.setTextIsSelectable(true);
                    }
                }

                @Override
                public void onError(String message) {
                    activeCall = null;
                    if (cardStatusView != null) cardStatusView.setText("翻译请求未完成");
                    if (cardAnswerView != null) cardAnswerView.setText(message);
                }
            }
        );
    }

    private void refreshCardLangChipStyles() {
        for (int i = 0; i < cardLangChips.size(); i++) {
            stylePill(cardLangChips.get(i), i == langModeIndex);
        }
    }

    private void attachCardDrag(View view, final int screenH) {
        final float[] drag = new float[3];
        view.setOnTouchListener((v, ev) -> {
            if (rootParams == null || rootHost == null || arOverlayMode) return false;
            switch (ev.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    drag[0] = ev.getRawY();
                    drag[1] = rootParams.y;
                    drag[2] = 0f;
                    return true;
                case MotionEvent.ACTION_MOVE: {
                    float dy = ev.getRawY() - drag[0];
                    if (Math.abs(dy) > dp(4)) drag[2] = 1f;
                    if (drag[2] > 0f) {
                        rootParams.y = Math.max(dp(24), Math.min(screenH - dp(220), Math.round(drag[1] - dy)));
                        try {
                            windowManager.updateViewLayout(rootHost, rootParams);
                        } catch (Exception ignored) {}
                    }
                    return true;
                }
                case MotionEvent.ACTION_UP:
                    if (drag[2] == 0f) v.performClick();
                    return true;
                case MotionEvent.ACTION_CANCEL:
                    return true;
            }
            return false;
        });
    }

    private void removeWindowOnly() {
        if (rootHost != null) {
            try {
                windowManager.removeView(rootHost);
            } catch (Exception ignored) {}
            rootHost = null;
        }
        rootParams = null;
        arCanvasView = null;
        arInspectorCard = null;
        cardLangChips.clear();
    }

    private void cancelActiveCall() {
        if (activeCall != null) {
            activeCall.cancel();
            activeCall = null;
        }
    }

    private String collectOnlyTranslatedJoined() {
        StringBuilder sb = new StringBuilder();
        for (TranslationBlock b : blocks) {
            if (!TextUtils.isEmpty(b.translatedText)) {
                if (sb.length() > 0) sb.append("\n\n");
                sb.append(b.translatedText);
            }
        }
        return sb.toString();
    }

    private String collectAllTranslatedOrSource() {
        StringBuilder sb = new StringBuilder();
        for (TranslationBlock b : blocks) {
            String val = !TextUtils.isEmpty(b.translatedText) ? b.translatedText : b.sourceText;
            if (!TextUtils.isEmpty(val)) {
                if (sb.length() > 0) sb.append('\n');
                sb.append(val);
            }
        }
        return sb.length() > 0 ? sb.toString() : fullSourceText;
    }

    private static String targetLanguageInstruction(String mode) {
        if ("zh".equals(mode)) return "自然流畅的简体中文";
        if ("en".equals(mode)) return "地道自然的英文（English）";
        if ("ja".equals(mode)) return "自然得体的日语（日本語）";
        return "自然流畅的简体中文（若原文主要已经是中文，则翻译为地道英文）";
    }

    private static boolean looksMostlyChinese(String text) {
        if (text == null || text.isEmpty()) return false;
        int cjk = 0;
        int latin = 0;
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c >= 0x4E00 && c <= 0x9FFF) cjk++;
            else if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')) latin++;
        }
        return cjk > 0 && cjk * 2 >= latin;
    }

    static List<TranslationBlock> extractMergedBlocks(
        JSONObject ocrJson,
        int regionOffsetX,
        int regionOffsetY,
        int statusBarHeight
    ) {
        List<TranslationBlock> rawBlocks = new ArrayList<>();
        if (ocrJson == null) return rawBlocks;

        JSONArray blocksArr = ocrJson.optJSONArray("blocks");
        JSONArray sourceArr = (blocksArr != null && blocksArr.length() > 0)
            ? blocksArr
            : ocrJson.optJSONArray("lines");
        if (sourceArr == null) return rawBlocks;

        for (int i = 0; i < sourceArr.length(); i++) {
            JSONObject item = sourceArr.optJSONObject(i);
            if (item == null) continue;
            String text = item.optString("text", "").trim();
            if (!isTranslatableSnippet(text)) continue;
            JSONObject b = item.optJSONObject("bounds");
            if (b == null) continue;
            int left = b.optInt("left", 0) + regionOffsetX;
            int top = b.optInt("top", 0) + regionOffsetY;
            int w = b.optInt("width", 0);
            int h = b.optInt("height", 0);
            if (w < 12 || h < 10) continue;
            // 跳过顶部系统状态栏电量/时间杂讯（全屏模式下）
            if (regionOffsetY == 0 && statusBarHeight > 0 && top + h <= statusBarHeight + 8) {
                continue;
            }
            rawBlocks.add(new TranslationBlock(new Rect(left, top, left + w, top + h), text));
        }

        // 按从上到下、从左到右排序，并限制最多 18 个核心文本块保证流式速度与阅读整洁
        Collections.sort(rawBlocks, (a, b) -> {
            int dy = a.screenBounds.top - b.screenBounds.top;
            if (Math.abs(dy) > 18) return Integer.compare(a.screenBounds.top, b.screenBounds.top);
            return Integer.compare(a.screenBounds.left, b.screenBounds.left);
        });
        if (rawBlocks.size() > 18) {
            return new ArrayList<>(rawBlocks.subList(0, 18));
        }
        return rawBlocks;
    }

    private static boolean isTranslatableSnippet(String text) {
        if (text == null) return false;
        String t = text.trim();
        if (t.length() < 2) {
            return t.length() == 1 && (t.charAt(0) >= 0x4E00 && t.charAt(0) <= 0x9FFF);
        }
        for (int i = 0; i < t.length(); i++) {
            char c = t.charAt(i);
            if (Character.isLetter(c) || (c >= 0x3040 && c <= 0x9FFF) || (c >= 0xAC00 && c <= 0xD7AF)) {
                return true;
            }
        }
        return false;
    }

    private TextView makePill(String text, boolean filled) {
        TextView tv = new TextView(context);
        tv.setText(text);
        tv.setTextSize(11.5f);
        tv.setSingleLine(true);
        tv.setGravity(Gravity.CENTER);
        tv.setPadding(dp(9), dp(5), dp(9), dp(5));
        stylePill(tv, filled);
        return tv;
    }

    private void stylePill(TextView tv, boolean filled) {
        if (tv == null) return;
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(11));
        if (filled) {
            bg.setColor(AstmoraOverlayService.OverlayTheme.brand(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.onBrand(context));
            tv.getPaint().setFakeBoldText(true);
        } else {
            bg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
                ? Color.argb(56, 255, 255, 255)
                : Color.argb(150, 236, 239, 238));
            bg.setStroke(1, AstmoraOverlayService.OverlayTheme.border(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
            tv.getPaint().setFakeBoldText(false);
        }
        tv.setBackground(bg);
    }

    private void addActionChip(LinearLayout row, View child, int gapPx) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2);
        lp.rightMargin = gapPx;
        row.addView(child, lp);
    }

    private void copyText(String text, String toast) {
        if (TextUtils.isEmpty(text)) return;
        ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
        if (cm != null) {
            cm.setPrimaryClip(ClipData.newPlainText("astmora", text));
            Toast.makeText(context, toast, Toast.LENGTH_SHORT).show();
        }
    }

    private int statusBarHeight() {
        int id = context.getResources().getIdentifier("status_bar_height", "dimen", "android");
        return id > 0 ? context.getResources().getDimensionPixelSize(id) : 0;
    }

    private int dp(float value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    /**
     * 画面贴译原位渲染画布：在原外文坐标处绘制自适应字号的深色高对比译文胶囊，点选可高亮并查看原文。
     */
    private final class ArBlocksCanvasView extends View {
        private final Paint cardPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint borderPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint activeBorderPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final TextPaint textPaint = new TextPaint(Paint.ANTI_ALIAS_FLAG);
        private final List<RectF> drawnRects = new ArrayList<>();
        private final int[] windowScreenOffset = new int[2];

        ArBlocksCanvasView(Context context) {
            super(context);
            cardPaint.setStyle(Paint.Style.FILL);
            cardPaint.setColor(Color.argb(234, 16, 19, 18));

            borderPaint.setStyle(Paint.Style.STROKE);
            borderPaint.setStrokeWidth(Math.max(1f, dp(1)));
            borderPaint.setColor(Color.argb(72, 255, 255, 255));

            activeBorderPaint.setStyle(Paint.Style.STROKE);
            activeBorderPaint.setStrokeWidth(dp(2));
            activeBorderPaint.setColor(AstmoraOverlayService.OverlayTheme.brandBright(context));
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            getLocationOnScreen(windowScreenOffset);
            int winX = windowScreenOffset[0];
            int winY = windowScreenOffset[1];
            int padH = dp(6);
            int padV = dp(4);
            int minW = dp(52);
            int maxScreenW = getWidth() - dp(12);

            drawnRects.clear();
            for (int i = 0; i < blocks.size(); i++) {
                TranslationBlock b = blocks.get(i);
                boolean translated = !TextUtils.isEmpty(b.translatedText);
                String display = translated ? b.translatedText : "···";

                float left = Math.max(dp(6), b.screenBounds.left - winX - padH / 2f);
                float top = Math.max(dp(56), b.screenBounds.top - winY - padV / 2f);
                float availW = Math.max(minW, Math.min(maxScreenW - left, b.screenBounds.width() + padH * 2f));
                int textLayoutW = Math.max(dp(36), Math.round(availW - padH * 2f));

                // 自适应字号，尽量贴合原框高度同时保证清晰可读
                float targetSp = 13.5f;
                StaticLayout layout = buildTextLayout(display, textLayoutW, targetSp, translated);
                while (targetSp > 10.5f && layout.getHeight() > b.screenBounds.height() * 1.45f + dp(12)) {
                    targetSp -= 1.0f;
                    layout = buildTextLayout(display, textLayoutW, targetSp, translated);
                }

                float boxH = Math.max(b.screenBounds.height(), layout.getHeight() + padV * 2f);
                float boxW = Math.max(b.screenBounds.width(), Math.min(availW, widestLine(layout) + padH * 2f));
                RectF rect = new RectF(left, top, left + boxW, top + boxH);
                drawnRects.add(rect);

                float radius = dp(8);
                canvas.drawRoundRect(rect, radius, radius, cardPaint);
                canvas.drawRoundRect(
                    rect,
                    radius,
                    radius,
                    i == inspectedBlockIndex ? activeBorderPaint : borderPaint
                );

                canvas.save();
                float textTop = rect.top + Math.max(padV, (rect.height() - layout.getHeight()) / 2f);
                canvas.translate(rect.left + padH, textTop);
                layout.draw(canvas);
                canvas.restore();
            }
        }

        private StaticLayout buildTextLayout(String text, int widthPx, float sp, boolean ready) {
            float scaledDensity = getResources().getDisplayMetrics().scaledDensity;
            textPaint.setTextSize(sp * scaledDensity);
            textPaint.setColor(ready ? Color.rgb(246, 248, 247) : AstmoraOverlayService.OverlayTheme.brandBright(getContext()));
            return StaticLayout.Builder.obtain(text, 0, text.length(), textPaint, widthPx)
                .setAlignment(Layout.Alignment.ALIGN_NORMAL)
                .setLineSpacing(0f, 1.12f)
                .setIncludePad(false)
                .build();
        }

        private float widestLine(StaticLayout layout) {
            float max = 0f;
            for (int i = 0; i < layout.getLineCount(); i++) {
                max = Math.max(max, layout.getLineWidth(i));
            }
            return max;
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            if (event.getActionMasked() == MotionEvent.ACTION_UP) {
                float x = event.getX();
                float y = event.getY();
                for (int i = drawnRects.size() - 1; i >= 0; i--) {
                    if (drawnRects.get(i).contains(x, y)) {
                        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                        showBlockInspector(i);
                        return true;
                    }
                }
                if (arInspectorCard != null && arInspectorCard.getVisibility() == View.VISIBLE) {
                    inspectedBlockIndex = -1;
                    arInspectorCard.setVisibility(View.GONE);
                    invalidate();
                    return true;
                }
                dismiss();
                return true;
            }
            return true;
        }
    }
}
