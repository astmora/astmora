package ai.astmora.workbench;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.view.animation.PathInterpolator;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.text.BreakIterator;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * 智能划词与炸词弹窗（Smart Selection & Word-Burst Sheet）。
 * 核心交互升级：
 * 1. 点击弹窗外空白处或按返回键立即关闭，顶部握把支持上下自由拖动避让正文；
 * 2. 顶部双模式切换：「分词挑词（炸词）」支持单指滑动连选（涂抹式多选）+ 一键连选补齐/全选/清空；「自由划选」支持原生全文光标划选；
 * 3. 原地即译/即解抽屉：点「译 翻译」或「✦ 解释」直接在当前面板内流式展示结果，不丢失已选词块；未单独挑词时默认操作全文。
 */
public final class OverlaySelectionSheet {
    public interface HostCallbacks {
        void onOpenFullTranslator(String text);
        void onAskAiWithPrompt(String title, String prompt);
        void onDismissed();
    }

    private final Context context;
    private final WindowManager windowManager;
    private final HostCallbacks host;

    private FrameLayout sheetHost;
    private LinearLayout sheetCard;
    private WindowManager.LayoutParams sheetParams;

    private String sourceText = "";
    private List<String> tokens = new ArrayList<>();
    private boolean[] picked = new boolean[0];
    private boolean burstMode = true;

    private TextView modeBurstTab;
    private TextView modeRawTab;
    private TextView selectionCountView;
    private LinearLayout chipQuickToolsRow;
    private ScrollView contentScroll;
    private WordChipFlowView chipFlowView;
    private TextView selectableRawView;

    private LinearLayout inlineResultWrap;
    private TextView inlineResultTitle;
    private TextView inlineResultBody;
    private TextView inlineExpandBtn;
    private String latestInlineResult = "";
    private String latestInlineMode = "";
    private OverlayAgentClient.ActiveCall activeInlineCall;

    public OverlaySelectionSheet(Context context, WindowManager windowManager, HostCallbacks host) {
        this.context = context;
        this.windowManager = windowManager;
        this.host = host;
    }

    public boolean isShowing() {
        return sheetHost != null;
    }

    public Rect currentWindowBounds(int statusBarTop) {
        if (sheetHost == null || sheetParams == null) return null;
        int w = sheetParams.width > 0 ? sheetParams.width : sheetHost.getWidth();
        int h = sheetHost.getHeight() > 0 ? sheetHost.getHeight() : sheetHost.getMeasuredHeight();
        if (w <= 0 || h <= 0) return null;
        int screenW = context.getResources().getDisplayMetrics().widthPixels;
        int screenH = context.getResources().getDisplayMetrics().heightPixels;
        int left = (screenW - w) / 2 + sheetParams.x;
        int top = screenH - sheetParams.y - h;
        return new Rect(left, Math.max(statusBarTop, top), left + w, top + h);
    }

    public void show(String rawText, int anchorX, int anchorY) {
        dismiss();
        String cleaned = rawText == null ? "" : rawText.trim();
        if (cleaned.isEmpty()) {
            Toast.makeText(context, "未识别到可用文字", Toast.LENGTH_SHORT).show();
            return;
        }
        this.sourceText = cleaned;
        this.tokens = tokenizeWords(cleaned);
        this.picked = new boolean[tokens.size()];
        // 默认进入「全文」模式，由用户按需手动点击切换至「炸词」模式
        this.burstMode = false;
        this.latestInlineResult = "";
        this.latestInlineMode = "";

        buildWindow(anchorY);
        renderBodyForMode();
        refreshSelectionSummary();
    }

    public void dismiss() {
        cancelInlineCall();
        if (sheetHost != null) {
            try {
                windowManager.removeView(sheetHost);
            } catch (Exception ignored) {}
            sheetHost = null;
        }
        sheetCard = null;
        sheetParams = null;
        modeBurstTab = null;
        modeRawTab = null;
        selectionCountView = null;
        chipQuickToolsRow = null;
        contentScroll = null;
        chipFlowView = null;
        selectableRawView = null;
        inlineResultWrap = null;
        inlineResultTitle = null;
        inlineResultBody = null;
        inlineExpandBtn = null;
        if (host != null) host.onDismissed();
    }

    private void buildWindow(int anchorY) {
        final int screenW = context.getResources().getDisplayMetrics().widthPixels;
        final int screenH = context.getResources().getDisplayMetrics().heightPixels;
        final int cardWidth = Math.min(dp(356), screenW - dp(20));

        sheetHost = new FrameLayout(context) {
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
        sheetHost.setBackgroundColor(Color.TRANSPARENT);

        sheetCard = new LinearLayout(context);
        sheetCard.setOrientation(LinearLayout.VERTICAL);
        sheetCard.setPadding(dp(12), dp(8), dp(12), dp(12));
        sheetCard.setBackground(AstmoraOverlayService.OverlayTheme.card(context, dp(22), dp(1), true));
        sheetCard.setClipToOutline(true);
        sheetCard.setClickable(true);

        // 1) Top Drag Handle Pill
        FrameLayout dragZone = new FrameLayout(context);
        dragZone.setPadding(0, dp(2), 0, dp(6));
        View handleBar = new View(context);
        GradientDrawable handleBg = new GradientDrawable();
        handleBg.setCornerRadius(dp(3));
        handleBg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
            ? Color.argb(90, 255, 255, 255)
            : Color.argb(72, 24, 28, 27));
        handleBar.setBackground(handleBg);
        dragZone.addView(handleBar, new FrameLayout.LayoutParams(dp(36), dp(4), Gravity.CENTER));
        sheetCard.addView(dragZone, new LinearLayout.LayoutParams(-1, -2));

        // 2) Header: Segmented Switch (分词挑词 | 自由划选) + Close
        LinearLayout header = new LinearLayout(context);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        LinearLayout segWrap = new LinearLayout(context);
        segWrap.setOrientation(LinearLayout.HORIZONTAL);
        segWrap.setPadding(dp(3), dp(3), dp(3), dp(3));
        GradientDrawable segBg = new GradientDrawable();
        segBg.setCornerRadius(dp(12));
        segBg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
            ? Color.argb(56, 255, 255, 255)
            : Color.argb(24, 16, 24, 20));
        segWrap.setBackground(segBg);

        modeRawTab = makeTabChip("≣ 全文", !burstMode);
        modeBurstTab = makeTabChip("✦ 炸词", burstMode);
        modeRawTab.setOnClickListener(v -> {
            if (burstMode) {
                burstMode = false;
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                renderBodyForMode();
                refreshSelectionSummary();
            }
        });
        modeBurstTab.setOnClickListener(v -> {
            if (!burstMode) {
                burstMode = true;
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                renderBodyForMode();
                refreshSelectionSummary();
            }
        });
        segWrap.addView(modeRawTab);
        segWrap.addView(modeBurstTab);
        header.addView(segWrap);

        View spacer = new View(context);
        header.addView(spacer, new LinearLayout.LayoutParams(0, 1, 1f));

        TextView closeBtn = makeActionChip("✕", false, true);
        closeBtn.setOnClickListener(v -> dismiss());
        header.addView(closeBtn);
        sheetCard.addView(header, new LinearLayout.LayoutParams(-1, -2));

        attachVerticalDrag(dragZone, screenH);
        attachVerticalDrag(spacer, screenH);

        // 3) Selection Summary & Quick Chip Tools (连选补齐 / 全选 / 反选 / 清空)
        LinearLayout subBar = new LinearLayout(context);
        subBar.setOrientation(LinearLayout.HORIZONTAL);
        subBar.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams subLp = new LinearLayout.LayoutParams(-1, -2);
        subLp.topMargin = dp(6);

        selectionCountView = new TextView(context);
        selectionCountView.setTextSize(11f);
        selectionCountView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
        selectionCountView.setSingleLine(true);
        selectionCountView.setEllipsize(TextUtils.TruncateAt.END);
        subBar.addView(selectionCountView, new LinearLayout.LayoutParams(0, -2, 1f));

        chipQuickToolsRow = new LinearLayout(context);
        chipQuickToolsRow.setOrientation(LinearLayout.HORIZONTAL);
        chipQuickToolsRow.setGravity(Gravity.CENTER_VERTICAL);

        TextView rangeBtn = makeMiniToolChip("连选首尾", v -> {
            if (fillContiguousRange(picked)) {
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                if (chipFlowView != null) chipFlowView.syncChipStyles();
                refreshSelectionSummary();
            } else {
                Toast.makeText(context, "请先点选首尾两个词即可一键补齐中间词块", Toast.LENGTH_SHORT).show();
            }
        });
        TextView allBtn = makeMiniToolChip("全选", v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            for (int i = 0; i < picked.length; i++) picked[i] = true;
            if (chipFlowView != null) chipFlowView.syncChipStyles();
            refreshSelectionSummary();
        });
        TextView clearBtn = makeMiniToolChip("清空", v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            for (int i = 0; i < picked.length; i++) picked[i] = false;
            if (chipFlowView != null) chipFlowView.syncChipStyles();
            refreshSelectionSummary();
        });
        addWithRightGap(chipQuickToolsRow, rangeBtn, dp(4));
        addWithRightGap(chipQuickToolsRow, allBtn, dp(4));
        chipQuickToolsRow.addView(clearBtn);

        subBar.addView(chipQuickToolsRow);
        sheetCard.addView(subBar, subLp);

        // 4) Scrollable Body (Word-Burst Swipe Flow OR Selectable Full Text)
        contentScroll = new ScrollView(context);
        contentScroll.setVerticalScrollBarEnabled(true);
        GradientDrawable bodyBg = new GradientDrawable();
        bodyBg.setCornerRadius(dp(14));
        bodyBg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
            ? Color.argb(38, 255, 255, 255)
            : Color.argb(130, 244, 246, 245));
        bodyBg.setStroke(1, AstmoraOverlayService.OverlayTheme.sidebarDivider(context));
        contentScroll.setBackground(bodyBg);
        contentScroll.setPadding(dp(8), dp(8), dp(8), dp(8));

        LinearLayout.LayoutParams scrollLp = new LinearLayout.LayoutParams(-1, Math.min(dp(188), screenH / 3));
        scrollLp.topMargin = dp(8);
        sheetCard.addView(contentScroll, scrollLp);

        // 5) Inline Instant Translation / AI Explanation Drawer (initially hidden)
        inlineResultWrap = new LinearLayout(context);
        inlineResultWrap.setOrientation(LinearLayout.VERTICAL);
        inlineResultWrap.setPadding(dp(10), dp(8), dp(10), dp(8));
        GradientDrawable inlineBg = new GradientDrawable();
        int accent = AstmoraOverlayService.OverlayTheme.brandBright(context);
        inlineBg.setCornerRadius(dp(14));
        inlineBg.setColor(Color.argb(
            AstmoraOverlayService.OverlayTheme.dark(context) ? 34 : 22,
            Color.red(accent), Color.green(accent), Color.blue(accent)
        ));
        inlineBg.setStroke(1, Color.argb(92, Color.red(accent), Color.green(accent), Color.blue(accent)));
        inlineResultWrap.setBackground(inlineBg);
        inlineResultWrap.setVisibility(View.GONE);

        LinearLayout inlineHeader = new LinearLayout(context);
        inlineHeader.setOrientation(LinearLayout.HORIZONTAL);
        inlineHeader.setGravity(Gravity.CENTER_VERTICAL);
        inlineResultTitle = new TextView(context);
        inlineResultTitle.setTextSize(11.5f);
        inlineResultTitle.getPaint().setFakeBoldText(true);
        inlineResultTitle.setTextColor(accent);
        inlineHeader.addView(inlineResultTitle, new LinearLayout.LayoutParams(0, -2, 1f));

        TextView copyInlineBtn = makeMiniToolChip("复制结果", v -> {
            if (!TextUtils.isEmpty(latestInlineResult)) {
                copyText(OverlayMarkdownRenderer.stripMarkdown(latestInlineResult), "已复制结果");
            }
        });
        addWithRightGap(inlineHeader, copyInlineBtn, dp(4));

        inlineExpandBtn = makeMiniToolChip("↗ 展开", v -> {
            String target = activeSelectedOrFullText();
            dismiss();
            if ("translate".equals(latestInlineMode)) {
                if (host != null) host.onOpenFullTranslator(target);
            } else {
                if (host != null) host.onAskAiWithPrompt("✦ 划词深问", "请深入解析以下内容：\n" + target);
            }
        });
        inlineHeader.addView(inlineExpandBtn);
        inlineResultWrap.addView(inlineHeader, new LinearLayout.LayoutParams(-1, -2));

        ScrollView inlineScroll = new ScrollView(context);
        inlineResultBody = new TextView(context);
        inlineResultBody.setTextSize(12.5f);
        inlineResultBody.setLineSpacing(dp(2), 1.12f);
        inlineResultBody.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        inlineScroll.addView(inlineResultBody, new ScrollView.LayoutParams(-1, -2));
        LinearLayout.LayoutParams inlineBodyLp = new LinearLayout.LayoutParams(-1, -2);
        inlineBodyLp.topMargin = dp(5);
        inlineResultWrap.addView(inlineScroll, inlineBodyLp);

        LinearLayout.LayoutParams inlineWrapLp = new LinearLayout.LayoutParams(-1, -2);
        inlineWrapLp.topMargin = dp(8);
        sheetCard.addView(inlineResultWrap, inlineWrapLp);

        // 6) Primary 5-Action Dock: 复制 (Primary) | 译 翻译 | ✦ 解释 | 🔍 搜索 | 📥 中转
        LinearLayout actionRow = new LinearLayout(context);
        actionRow.setOrientation(LinearLayout.HORIZONTAL);
        actionRow.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams actLp = new LinearLayout.LayoutParams(-1, -2);
        actLp.topMargin = dp(10);

        TextView copyBtn = makeActionChip("📋 复制", true, false);
        copyBtn.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            String target = activeSelectedOrFullText();
            copyText(target, null);
            copyBtn.setText("✓ 已复制");
            copyBtn.postDelayed(() -> {
                if (sheetHost != null) copyBtn.setText("📋 复制");
            }, 1100L);
        });

        TextView transBtn = makeActionChip("译 翻译", false, false);
        transBtn.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            runInlineTranslate(activeSelectedOrFullText());
        });
        transBtn.setOnLongClickListener(v -> {
            String target = activeSelectedOrFullText();
            dismiss();
            if (host != null) host.onOpenFullTranslator(target);
            return true;
        });

        TextView explainBtn = makeActionChip("✦ 解释", false, false);
        explainBtn.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            runInlineExplain(activeSelectedOrFullText());
        });
        explainBtn.setOnLongClickListener(v -> {
            String target = activeSelectedOrFullText();
            dismiss();
            if (host != null) host.onAskAiWithPrompt("✦ 划词问 AI", "请帮我解释/总结以下内容：\n" + target);
            return true;
        });

        TextView searchBtn = makeActionChip("🔍 搜索", false, false);
        searchBtn.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            String target = activeSelectedOrFullText();
            openWebSearch(target);
            dismiss();
        });

        TextView stashBtn = makeActionChip("📥 中转", false, false);
        stashBtn.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            String target = activeSelectedOrFullText();
            OverlayStashStore.addText(context, target, OverlayStashStore.SOURCE_EXTRACT);
            Toast.makeText(context, "已存入中转站（长按可直传电脑）", Toast.LENGTH_SHORT).show();
        });
        stashBtn.setOnLongClickListener(v -> {
            String target = activeSelectedOrFullText();
            OverlayAgentClient.relayToDesktop(context, target, null, "炸词选段", new OverlayAgentClient.SimpleCallback() {
                @Override
                public void onSuccess(String message) {
                    Toast.makeText(context, message, Toast.LENGTH_SHORT).show();
                }

                @Override
                public void onError(String message) {
                    Toast.makeText(context, message, Toast.LENGTH_SHORT).show();
                }
            });
            return true;
        });

        addWeightedAction(actionRow, copyBtn, true);
        addWeightedAction(actionRow, transBtn, true);
        addWeightedAction(actionRow, explainBtn, true);
        addWeightedAction(actionRow, searchBtn, true);
        addWeightedAction(actionRow, stashBtn, false);

        sheetCard.addView(actionRow, actLp);
        sheetHost.addView(sheetCard, new FrameLayout.LayoutParams(cardWidth, -2));

        sheetParams = new WindowManager.LayoutParams(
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
        sheetParams.gravity = Gravity.CENTER_HORIZONTAL | Gravity.BOTTOM;
        // 智能避开点击热点：若选中点在下半屏则适度上移或稳居底部安全区
        int baseBottomOffset = (anchorY > screenH * 2 / 3) ? dp(92) : dp(64);
        sheetParams.y = baseBottomOffset;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            try {
                sheetParams.flags |= WindowManager.LayoutParams.FLAG_BLUR_BEHIND;
                sheetParams.setBlurBehindRadius(dp(24));
            } catch (Throwable ignored) {}
        }

        try {
            windowManager.addView(sheetHost, sheetParams);
            sheetCard.setTranslationY(dp(22));
            sheetCard.setAlpha(0f);
            sheetCard.animate()
                .translationY(0f)
                .alpha(1f)
                .setDuration(210L)
                .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f))
                .start();
        } catch (Exception ignored) {
            sheetHost = null;
        }
    }

    private void renderBodyForMode() {
        if (contentScroll == null) return;
        styleTabChip(modeBurstTab, burstMode);
        styleTabChip(modeRawTab, !burstMode);
        if (chipQuickToolsRow != null) {
            chipQuickToolsRow.setVisibility(burstMode ? View.VISIBLE : View.GONE);
        }

        contentScroll.removeAllViews();
        if (burstMode) {
            setWindowFocusable(false);
            selectableRawView = null;
            chipFlowView = new WordChipFlowView(context, tokens, picked, () -> {
                refreshSelectionSummary();
            });
            contentScroll.addView(chipFlowView, new ScrollView.LayoutParams(-1, -2));
        } else {
            chipFlowView = null;
            // 全文自由划选需要窗口可获焦以显示系统选词水滴手柄与支持返回键
            setWindowFocusable(true);
            selectableRawView = new TextView(context);
            selectableRawView.setText(sourceText);
            selectableRawView.setTextSize(13.5f);
            selectableRawView.setLineSpacing(dp(3), 1.18f);
            selectableRawView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
            selectableRawView.setTextIsSelectable(true);
            selectableRawView.setPadding(dp(4), dp(2), dp(4), dp(4));
            contentScroll.addView(selectableRawView, new ScrollView.LayoutParams(-1, -2));
        }
    }

    private void setWindowFocusable(boolean focusable) {
        if (sheetHost == null || sheetParams == null) return;
        int oldFlags = sheetParams.flags;
        if (focusable) {
            sheetParams.flags &= ~WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
        } else {
            sheetParams.flags |= WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
        }
        if (oldFlags != sheetParams.flags && sheetHost.isAttachedToWindow()) {
            try {
                windowManager.updateViewLayout(sheetHost, sheetParams);
            } catch (Exception ignored) {}
        }
    }

    private void refreshSelectionSummary() {
        if (selectionCountView == null) return;
        if (!burstMode) {
            selectionCountView.setText("默认全文 (" + sourceText.length() + "字) · 长按选局部，或点「✦ 炸词」拆词");
            return;
        }
        int count = 0;
        for (boolean b : picked) {
            if (b) count++;
        }
        if (count == 0) {
            selectionCountView.setText("滑动可连续涂选词块 · 未选时默认全文 (" + sourceText.length() + "字)");
        } else {
            String joined = joinSelectedWords(tokens, picked);
            selectionCountView.setText("已选 " + count + "/" + tokens.size() + " 词 · " + joined.length() + " 字");
        }
    }

    private String activeSelectedOrFullText() {
        if (!burstMode && selectableRawView != null && selectableRawView.hasSelection()) {
            int s = Math.max(0, Math.min(selectableRawView.getSelectionStart(), selectableRawView.getSelectionEnd()));
            int e = Math.max(0, Math.max(selectableRawView.getSelectionStart(), selectableRawView.getSelectionEnd()));
            CharSequence cs = selectableRawView.getText();
            if (cs != null && e > s && e <= cs.length()) {
                String sub = cs.subSequence(s, e).toString().trim();
                if (!sub.isEmpty()) return sub;
            }
        }
        if (burstMode) {
            String pickedText = joinSelectedWords(tokens, picked).trim();
            if (!pickedText.isEmpty()) return pickedText;
        }
        return sourceText;
    }

    private void runInlineTranslate(String text) {
        if (TextUtils.isEmpty(text)) return;
        latestInlineMode = "translate";
        String prompt = "请将下面内容精准自然地翻译（若为外文则译为流畅中文，若为中文则译为地道英文；如果是单个词或短语请附简明词义与搭配，直接输出译文不要多余寒暄）：\n"
            + text;
        startInlineStream("译 原地快译", prompt);
    }

    private void runInlineExplain(String text) {
        if (TextUtils.isEmpty(text)) return;
        latestInlineMode = "explain";
        String prompt = "请用精炼易懂的中文解释或总结以下内容的重点（不超过 120 字，直奔主题）：\n" + text;
        startInlineStream("✦ 重点速解", prompt);
    }

    private void startInlineStream(String headerLabel, String prompt) {
        cancelInlineCall();
        if (inlineResultWrap == null || inlineResultTitle == null || inlineResultBody == null) return;
        inlineResultWrap.setVisibility(View.VISIBLE);
        inlineResultTitle.setText(headerLabel + " · 思考中…");
        inlineResultBody.setText("正在极速生成…");
        latestInlineResult = "";
        if (inlineExpandBtn != null) {
            inlineExpandBtn.setText("translate".equals(latestInlineMode) ? "↗ 翻译卡" : "↗ 深问");
        }

        String agent = OverlayPreferences.quickAskAgent(context);
        activeInlineCall = OverlayAgentClient.streamChat(
            context,
            agent,
            OverlayAgentClient.OVERLAY_SESSION_AUTO,
            prompt,
            null,
            null,
            new OverlayAgentClient.StreamCallback() {
                @Override
                public void onStatus(String status) {
                    if (inlineResultTitle != null) {
                        inlineResultTitle.setText(headerLabel + " · " + status);
                    }
                }

                @Override
                public void onDelta(String fullAnswer) {
                    latestInlineResult = fullAnswer;
                    if (inlineResultBody != null) {
                        inlineResultBody.setText(OverlayMarkdownRenderer.render(context, fullAnswer));
                    }
                }

                @Override
                public void onDone(String finalAnswer) {
                    activeInlineCall = null;
                    latestInlineResult = finalAnswer;
                    if (inlineResultTitle != null) {
                        inlineResultTitle.setText(headerLabel);
                    }
                    if (inlineResultBody != null) {
                        inlineResultBody.setText(OverlayMarkdownRenderer.render(context, finalAnswer));
                    }
                }

                @Override
                public void onError(String message) {
                    activeInlineCall = null;
                    if (inlineResultTitle != null) {
                        inlineResultTitle.setText(headerLabel + " · 失败");
                    }
                    if (inlineResultBody != null) {
                        inlineResultBody.setText(message);
                    }
                }
            }
        );
    }

    private void cancelInlineCall() {
        if (activeInlineCall != null) {
            activeInlineCall.cancel();
            activeInlineCall = null;
        }
    }

    private void attachVerticalDrag(View handleView, final int screenH) {
        final float[] drag = new float[3];
        handleView.setOnTouchListener((v, ev) -> {
            if (sheetParams == null || sheetHost == null) return false;
            switch (ev.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    drag[0] = ev.getRawY();
                    drag[1] = sheetParams.y;
                    drag[2] = 0f;
                    return true;
                case MotionEvent.ACTION_MOVE: {
                    float dy = ev.getRawY() - drag[0];
                    if (Math.abs(dy) > dp(4)) drag[2] = 1f;
                    if (drag[2] > 0f) {
                        // Gravity.BOTTOM -> y 增大向上移动
                        sheetParams.y = clamp(Math.round(drag[1] - dy), dp(24), Math.max(dp(64), screenH - dp(220)));
                        try {
                            windowManager.updateViewLayout(sheetHost, sheetParams);
                        } catch (Exception ignored) {}
                    }
                    return true;
                }
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL:
                    return true;
            }
            return false;
        });
    }

    private void copyText(String value, String customToast) {
        if (TextUtils.isEmpty(value)) return;
        ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
        if (cm != null) {
            cm.setPrimaryClip(ClipData.newPlainText("astmora", value));
            String msg = customToast != null
                ? customToast
                : ("已复制：" + (value.length() > 22 ? value.substring(0, 22) + "…" : value));
            Toast.makeText(context, msg, Toast.LENGTH_SHORT).show();
        }
    }

    private void openWebSearch(String query) {
        if (TextUtils.isEmpty(query)) return;
        try {
            String trimmed = query.length() > 120 ? query.substring(0, 120) : query;
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse("https://www.bing.com/search?q=" + Uri.encode(trimmed)));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(intent);
        } catch (Exception error) {
            Toast.makeText(context, "未找到可用浏览器", Toast.LENGTH_SHORT).show();
        }
    }

    private TextView makeTabChip(String label, boolean active) {
        TextView tv = new TextView(context);
        tv.setText(label);
        tv.setTextSize(11.5f);
        tv.setPadding(dp(10), dp(5), dp(10), dp(5));
        tv.setGravity(Gravity.CENTER);
        styleTabChip(tv, active);
        return tv;
    }

    private void styleTabChip(TextView tv, boolean active) {
        if (tv == null) return;
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(9));
        if (active) {
            bg.setColor(AstmoraOverlayService.OverlayTheme.brand(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.onBrand(context));
            tv.getPaint().setFakeBoldText(true);
        } else {
            bg.setColor(Color.TRANSPARENT);
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
            tv.getPaint().setFakeBoldText(false);
        }
        tv.setBackground(bg);
    }

    private TextView makeMiniToolChip(String label, View.OnClickListener onClick) {
        TextView tv = new TextView(context);
        tv.setText(label);
        tv.setTextSize(10.5f);
        tv.setPadding(dp(7), dp(3), dp(7), dp(3));
        tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(8));
        bg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
            ? Color.argb(46, 255, 255, 255)
            : Color.argb(120, 232, 236, 234));
        tv.setBackground(bg);
        tv.setOnClickListener(onClick);
        return tv;
    }

    private TextView makeActionChip(String label, boolean primary, boolean compact) {
        TextView tv = new TextView(context);
        tv.setText(label);
        tv.setTextSize(11.5f);
        tv.setSingleLine(true);
        tv.setGravity(Gravity.CENTER);
        tv.setPadding(dp(compact ? 9 : 6), dp(compact ? 5 : 7), dp(compact ? 9 : 6), dp(compact ? 5 : 7));
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(12));
        if (primary) {
            bg.setColor(AstmoraOverlayService.OverlayTheme.brand(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.onBrand(context));
            tv.getPaint().setFakeBoldText(true);
        } else {
            bg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
                ? Color.argb(52, 255, 255, 255)
                : Color.argb(150, 236, 239, 238));
            bg.setStroke(1, AstmoraOverlayService.OverlayTheme.border(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        }
        tv.setBackground(bg);
        return tv;
    }

    private void addWithRightGap(LinearLayout row, View child, int gapPx) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2);
        lp.rightMargin = gapPx;
        row.addView(child, lp);
    }

    private void addWeightedAction(LinearLayout row, View child, boolean rightGap) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, -2, 1f);
        if (rightGap) lp.rightMargin = dp(5);
        row.addView(child, lp);
    }

    private int dp(int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    private static int clamp(int v, int min, int max) {
        return Math.max(min, Math.min(max, v));
    }

    // =========================================================
    // 纯逻辑与分词算法（包级可见，直接供 JUnit 实证测试）
    // =========================================================

    static List<String> tokenizeWords(String text) {
        List<String> words = new ArrayList<>();
        if (text == null) return words;
        String source = text.trim();
        if (source.isEmpty()) return words;
        BreakIterator iterator = BreakIterator.getWordInstance(Locale.CHINA);
        iterator.setText(source);
        int start = iterator.first();
        for (int end = iterator.next(); end != BreakIterator.DONE; start = end, end = iterator.next()) {
            String token = source.substring(start, end).trim();
            if (token.isEmpty()) continue;
            // 保留有意义词元及关键连接符（URL/路径/数字小数点/常见标点独立短块），忽略纯空白
            if (hasMeaningfulChar(token)) {
                words.add(token);
            }
        }
        if (words.isEmpty()) {
            words.add(source);
        }
        return words;
    }

    static String joinSelectedWords(List<String> words, boolean[] picked) {
        if (words == null || picked == null) return "";
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < words.size() && i < picked.length; i++) {
            if (!picked[i]) continue;
            String w = words.get(i);
            if (w == null || w.isEmpty()) continue;
            if (out.length() > 0 && needsSpaceBetween(out.charAt(out.length() - 1), w.charAt(0))) {
                out.append(' ');
            }
            out.append(w);
        }
        return out.toString();
    }

    /**
     * 将第一个已选词与最后一个已选词之间的区间全部补齐选中。
     */
    static boolean fillContiguousRange(boolean[] picked) {
        if (picked == null || picked.length < 2) return false;
        int first = -1;
        int last = -1;
        for (int i = 0; i < picked.length; i++) {
            if (picked[i]) {
                if (first < 0) first = i;
                last = i;
            }
        }
        if (first < 0 || last <= first) return false;
        boolean changed = false;
        for (int i = first; i <= last; i++) {
            if (!picked[i]) {
                picked[i] = true;
                changed = true;
            }
        }
        return changed;
    }

    private static boolean needsSpaceBetween(char left, char right) {
        return isAsciiWord(left) && isAsciiWord(right);
    }

    private static boolean isAsciiWord(char c) {
        return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9');
    }

    private static boolean hasMeaningfulChar(String token) {
        for (int i = 0; i < token.length(); ) {
            int cp = token.codePointAt(i);
            if (Character.isLetterOrDigit(cp) || isCjkOrKana(cp) || "@#/_.-:+%$¥€".indexOf(cp) >= 0) {
                return true;
            }
            i += Character.charCount(cp);
        }
        return false;
    }

    private static boolean isCjkOrKana(int cp) {
        Character.UnicodeBlock b = Character.UnicodeBlock.of(cp);
        return b == Character.UnicodeBlock.CJK_UNIFIED_IDEOGRAPHS
            || b == Character.UnicodeBlock.CJK_UNIFIED_IDEOGRAPHS_EXTENSION_A
            || b == Character.UnicodeBlock.CJK_COMPATIBILITY_IDEOGRAPHS
            || b == Character.UnicodeBlock.HIRAGANA
            || b == Character.UnicodeBlock.KATAKANA
            || b == Character.UnicodeBlock.HANGUL_SYLLABLES;
    }

    /**
     * 支持单指点击 + 横向/斜向连续滑动涂抹选词（Big Bang 顺滑连选体验）的自适应流式布局。
     */
    private static final class WordChipFlowView extends ViewGroup {
        interface SelectionChangeListener {
            void onChanged();
        }

        private final List<String> words;
        private final boolean[] picked;
        private final SelectionChangeListener listener;
        private final List<TextView> chipViews = new ArrayList<>();
        private final int hGap;
        private final int vGap;

        private int touchedIndex = -1;
        private boolean paintTargetState = true;
        private boolean slidePainting = false;
        private float downX;
        private float downY;

        WordChipFlowView(Context context, List<String> words, boolean[] picked, SelectionChangeListener listener) {
            super(context);
            this.words = words;
            this.picked = picked;
            this.listener = listener;
            float d = context.getResources().getDisplayMetrics().density;
            this.hGap = Math.round(6 * d);
            this.vGap = Math.round(6 * d);

            for (int i = 0; i < words.size(); i++) {
                TextView tv = new TextView(context);
                tv.setText(words.get(i));
                tv.setTextSize(13f);
                int ph = Math.round(10 * d);
                int pv = Math.round(5.5f * d);
                tv.setPadding(ph, pv, ph, pv);
                applyChipStyle(tv, picked[i]);
                chipViews.add(tv);
                addView(tv);
            }
        }

        void syncChipStyles() {
            for (int i = 0; i < chipViews.size() && i < picked.length; i++) {
                applyChipStyle(chipViews.get(i), picked[i]);
            }
        }

        private void applyChipStyle(TextView tv, boolean isSelected) {
            Context c = getContext();
            float d = c.getResources().getDisplayMetrics().density;
            GradientDrawable bg = new GradientDrawable();
            bg.setCornerRadius(Math.round(10 * d));
            if (isSelected) {
                bg.setColor(AstmoraOverlayService.OverlayTheme.brand(c));
                tv.setTextColor(AstmoraOverlayService.OverlayTheme.onBrand(c));
                tv.getPaint().setFakeBoldText(true);
            } else {
                bg.setColor(AstmoraOverlayService.OverlayTheme.dark(c)
                    ? Color.argb(48, 255, 255, 255)
                    : Color.argb(190, 255, 255, 255));
                bg.setStroke(Math.max(1, Math.round(d)), AstmoraOverlayService.OverlayTheme.border(c));
                tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(c));
                tv.getPaint().setFakeBoldText(false);
            }
            tv.setBackground(bg);
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent ev) {
            return true;
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            float x = event.getX();
            float y = event.getY();
            int action = event.getActionMasked();

            if (action == MotionEvent.ACTION_DOWN) {
                downX = x;
                downY = y;
                slidePainting = false;
                touchedIndex = findChipIndexAt(x, y);
                if (touchedIndex >= 0) {
                    paintTargetState = !picked[touchedIndex];
                }
                return true;
            }

            if (action == MotionEvent.ACTION_MOVE) {
                float dx = Math.abs(x - downX);
                float dy = Math.abs(y - downY);
                int touchSlop = Math.round(8 * getResources().getDisplayMetrics().density);
                if (!slidePainting && (dx > touchSlop || (dx > touchSlop * 0.6f && dx >= dy * 0.75f))) {
                    if (touchedIndex >= 0 || findChipIndexAt(x, y) >= 0) {
                        slidePainting = true;
                        if (getParent() != null) {
                            getParent().requestDisallowInterceptTouchEvent(true);
                        }
                        if (touchedIndex >= 0 && picked[touchedIndex] != paintTargetState) {
                            setPickedAt(touchedIndex, paintTargetState);
                        }
                    }
                }
                if (slidePainting) {
                    int idx = findChipIndexAt(x, y);
                    if (idx >= 0 && picked[idx] != paintTargetState) {
                        setPickedAt(idx, paintTargetState);
                    }
                    return true;
                }
            }

            if (action == MotionEvent.ACTION_UP) {
                if (!slidePainting && touchedIndex >= 0) {
                    int upIdx = findChipIndexAt(x, y);
                    if (upIdx == touchedIndex) {
                        setPickedAt(touchedIndex, paintTargetState);
                    }
                }
                touchedIndex = -1;
                slidePainting = false;
                return true;
            }

            if (action == MotionEvent.ACTION_CANCEL) {
                touchedIndex = -1;
                slidePainting = false;
                return true;
            }
            return super.onTouchEvent(event);
        }

        private void setPickedAt(int index, boolean state) {
            if (index < 0 || index >= picked.length) return;
            picked[index] = state;
            applyChipStyle(chipViews.get(index), state);
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            if (listener != null) listener.onChanged();
        }

        private int findChipIndexAt(float x, float y) {
            int ix = Math.round(x);
            int iy = Math.round(y);
            for (int i = 0; i < getChildCount(); i++) {
                View c = getChildAt(i);
                if (ix >= c.getLeft() - hGap / 2
                    && ix <= c.getRight() + hGap / 2
                    && iy >= c.getTop() - vGap / 2
                    && iy <= c.getBottom() + vGap / 2) {
                    return i;
                }
            }
            return -1;
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int maxWidth = MeasureSpec.getSize(widthMeasureSpec);
            if (maxWidth <= 0) {
                maxWidth = getResources().getDisplayMetrics().widthPixels;
            }
            int availW = Math.max(40, maxWidth - getPaddingLeft() - getPaddingRight());
            int x = 0;
            int y = getPaddingTop();
            int rowH = 0;

            int childWSpec = MeasureSpec.makeMeasureSpec(availW, MeasureSpec.AT_MOST);
            int childHSpec = MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED);

            for (int i = 0; i < getChildCount(); i++) {
                View child = getChildAt(i);
                child.measure(childWSpec, childHSpec);
                int cw = child.getMeasuredWidth();
                int ch = child.getMeasuredHeight();
                if (x > 0 && x + cw > availW) {
                    x = 0;
                    y += rowH + vGap;
                    rowH = 0;
                }
                x += cw + hGap;
                rowH = Math.max(rowH, ch);
            }
            int totalH = y + rowH + getPaddingBottom();
            setMeasuredDimension(maxWidth, resolveSize(totalH, heightMeasureSpec));
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            int availW = Math.max(40, (r - l) - getPaddingLeft() - getPaddingRight());
            int x = getPaddingLeft();
            int y = getPaddingTop();
            int rowH = 0;

            for (int i = 0; i < getChildCount(); i++) {
                View child = getChildAt(i);
                int cw = child.getMeasuredWidth();
                int ch = child.getMeasuredHeight();
                if (x > getPaddingLeft() && (x - getPaddingLeft()) + cw > availW) {
                    x = getPaddingLeft();
                    y += rowH + vGap;
                    rowH = 0;
                }
                child.layout(x, y, x + cw, y + ch);
                x += cw + hGap;
                rowH = Math.max(rowH, ch);
            }
        }
    }
}
