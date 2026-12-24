package ai.astmora.workbench;

import android.Manifest;
import android.app.PendingIntent;
import android.app.RemoteInput;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.animation.PathInterpolator;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import androidx.core.content.ContextCompat;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * 悬浮轻聊与识屏问答控制器（Quick Ask & Screen Inspect Sheet）。
 * 核心体验升级：
 * 1. 顶部拖拽横条可上下自由悬停避让正文，支持一键展开/收起阅读高度；
 * 2. 原生 Spannable Markdown 渲染（消除裸 `**` / `###` 符号）+ 回答完成后支持长按自由选字与一键「🔍 炸词」；
 * 3. 内置快捷提问指令胶囊（总结要点 / 翻译外文 / 提取待办数据 / 解释报错），免打字即点即问；
 * 4. 默认走独立「悬浮副驾驶」分支会话，不污染主对话且支持一键「↗ 工作台」无缝接续。
 */
public final class OverlayQuickAskController {
    public interface HostCallbacks {
        void openWorkbench(String agentId, String session);
        void openVoiceCall(String agentId, String session);
        void openNotificationOriginal(AstmoraOverlayService.OverlayNotification item);
        void onOpenSelectionSheet(String text);
        void onDismissed();
    }

    private final Context context;
    private final WindowManager windowManager;
    private final HostCallbacks host;
    private final Handler main = new Handler(Looper.getMainLooper());

    private FrameLayout sheetHost;
    private LinearLayout sheetCard;
    private WindowManager.LayoutParams sheetParams;
    private boolean focusableEnabled;
    private boolean expandedHeight;
    private int userBaseY;
    private int activeImeHeight;

    private TextView statusView;
    private TextView expandToggleChip;
    private HorizontalScrollView quickPromptsScroll;
    private TextView answerView;
    private ScrollView answerScroll;
    private LinearLayout resultActionsRow;
    private LinearLayout suggestionContainer;
    private EditText inputField;
    private TextView sendButton;
    private TextView voiceButton;
    private TextView screenToggleChip;
    private FrameLayout imagePreviewWrap;
    private ImageView imagePreviewView;

    private boolean includeScreen;
    private Bitmap attachedBitmap;
    private String currentAgent;
    private String currentSession;
    private String latestAnswer = "";
    private OverlayAgentClient.ActiveCall activeCall;

    private SpeechRecognizer speechRecognizer;
    private StreamingVoiceSession streamingVoiceSession;
    private boolean listeningVoice;
    private boolean transcribingVoice;
    private boolean preferSystemSpeech;

    public OverlayQuickAskController(Context context, WindowManager windowManager, HostCallbacks host) {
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
        int sw = context.getResources().getDisplayMetrics().widthPixels;
        int sh = context.getResources().getDisplayMetrics().heightPixels;
        int left = (sw - w) / 2 + sheetParams.x;
        int top = sh - sheetParams.y - h;
        return new Rect(left, Math.max(statusBarTop, top), left + w, top + h);
    }

    /**
     * 打开悬浮轻聊卡：支持预设问题、可选附图、可选自动附带当前屏、可选立即开麦语音输入。
     */
    public void openQuickAsk(
        String title,
        String initialPrompt,
        Bitmap optionalBitmap,
        boolean defaultIncludeScreen,
        boolean autoSend,
        boolean startVoiceImmediately
    ) {
        dismiss();
        currentAgent = OverlayPreferences.quickAskAgent(context);
        currentSession = OverlayAgentClient.OVERLAY_SESSION_AUTO;
        includeScreen = defaultIncludeScreen && optionalBitmap == null;
        expandedHeight = false;
        setAttachedBitmap(optionalBitmap);
        latestAnswer = "";

        buildSheetWindow(
            TextUtils.isEmpty(title) ? "✦ Astmora 轻聊" : title,
            true,
            !autoSend,
            null
        );

        if (!TextUtils.isEmpty(initialPrompt) && inputField != null) {
            inputField.setText(initialPrompt);
            inputField.setSelection(initialPrompt.length());
        }

        if (autoSend && !TextUtils.isEmpty(initialPrompt)) {
            submitQuickAsk();
        } else if (startVoiceImmediately) {
            main.postDelayed(this::toggleVoiceRecognition, 180L);
        }
    }

    /**
     * 打开通知原地微回复卡片。
     */
    public void openInlineNotificationReply(AstmoraOverlayService.OverlayNotification item) {
        if (item == null) return;
        dismiss();
        currentAgent = !TextUtils.isEmpty(item.replyAgent)
            ? item.replyAgent
            : OverlayPreferences.quickAskAgent(context);
        currentSession = !TextUtils.isEmpty(item.replySession)
            ? item.replySession
            : (item.internal ? "main" : OverlayAgentClient.OVERLAY_SESSION_AUTO);
        includeScreen = false;
        expandedHeight = false;
        setAttachedBitmap(null);
        latestAnswer = item.message == null ? "" : item.message;

        String headerTitle = (!TextUtils.isEmpty(item.title) ? item.title : item.appName)
            + (item.internal ? " · 原地回复" : (" · " + item.appName));
        buildSheetWindow(headerTitle, false, false, item);

        if (answerView != null) {
            answerView.setText(OverlayMarkdownRenderer.render(
                context,
                TextUtils.isEmpty(item.message) ? "（无正文）" : item.message
            ));
            answerView.setTextIsSelectable(true);
        }
        if (statusView != null) {
            if (item.internal) {
                statusView.setText("原地回复 · 不离开当前应用");
            } else if (item.canDirectReply()) {
                statusView.setText("支持 AI 拟回复并直接发送至 " + item.appName);
            } else {
                statusView.setText("该通知不支持系统直回，可直接让 Astmora 分析");
            }
        }
        if (!item.internal && item.canDirectReply()) {
            requestExternalAiSuggestions(item);
        }
    }

    public void dismiss() {
        stopVoiceRecognition();
        cancelActiveCall();
        hideKeyboard();
        if (sheetHost != null) {
            try {
                windowManager.removeView(sheetHost);
            } catch (Exception ignored) {}
            sheetHost = null;
        }
        sheetCard = null;
        sheetParams = null;
        focusableEnabled = false;
        statusView = null;
        expandToggleChip = null;
        quickPromptsScroll = null;
        answerView = null;
        answerScroll = null;
        resultActionsRow = null;
        suggestionContainer = null;
        inputField = null;
        sendButton = null;
        voiceButton = null;
        screenToggleChip = null;
        imagePreviewWrap = null;
        imagePreviewView = null;
        clearAttachedBitmap();
        if (host != null) host.onDismissed();
    }

    private void buildSheetWindow(
        String titleText,
        boolean showScreenToggle,
        boolean showStarterChips,
        AstmoraOverlayService.OverlayNotification replyItem
    ) {
        final int screenWidth = context.getResources().getDisplayMetrics().widthPixels;
        final int screenHeight = context.getResources().getDisplayMetrics().heightPixels;
        final int cardWidth = Math.min(dp(356), screenWidth - dp(20));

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

        // 0) Top Drag Handle Pill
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

        // 1) Header
        LinearLayout header = new LinearLayout(context);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        TextView titleView = new TextView(context);
        titleView.setText(titleText);
        titleView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        titleView.setTextSize(13.5f);
        titleView.getPaint().setFakeBoldText(true);
        titleView.setSingleLine(true);
        titleView.setEllipsize(TextUtils.TruncateAt.END);
        header.addView(titleView, new LinearLayout.LayoutParams(0, -2, 1f));

        attachVerticalDrag(dragZone, screenHeight);
        attachVerticalDrag(titleView, screenHeight);

        if (showScreenToggle) {
            screenToggleChip = makeChip(includeScreen ? "✓ 带当前屏" : "+ 带当前屏", includeScreen);
            screenToggleChip.setOnClickListener(v -> {
                includeScreen = !includeScreen;
                styleChip(screenToggleChip, includeScreen);
                screenToggleChip.setText(includeScreen ? "✓ 带当前屏" : "+ 带当前屏");
                v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            });
            LinearLayout.LayoutParams chipLp = new LinearLayout.LayoutParams(-2, -2);
            chipLp.rightMargin = dp(5);
            header.addView(screenToggleChip, chipLp);
        } else if (replyItem != null) {
            TextView openOrig = makeChip(replyItem.internal ? "↗ 工作台" : "↗ 打开", false);
            openOrig.setOnClickListener(v -> {
                dismiss();
                if (host != null) host.openNotificationOriginal(replyItem);
            });
            LinearLayout.LayoutParams openLp = new LinearLayout.LayoutParams(-2, -2);
            openLp.rightMargin = dp(5);
            header.addView(openOrig, openLp);
        }

        TextView voiceCallChip = makeChip("通话", false);
        voiceCallChip.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
            String agent = currentAgent;
            String session = (currentSession == null || currentSession.startsWith("overlay:"))
                ? "main"
                : currentSession;
            dismiss();
            if (host != null) host.openVoiceCall(agent, session);
        });
        LinearLayout.LayoutParams callLp = new LinearLayout.LayoutParams(-2, -2);
        callLp.rightMargin = dp(5);
        header.addView(voiceCallChip, callLp);

        expandToggleChip = makeChip("⤢", false);
        expandToggleChip.setOnClickListener(v -> {
            expandedHeight = !expandedHeight;
            expandToggleChip.setText(expandedHeight ? "⤡" : "⤢");
            applyImeLiftAndAnswerHeight();
        });
        LinearLayout.LayoutParams expLp = new LinearLayout.LayoutParams(-2, -2);
        expLp.rightMargin = dp(5);
        header.addView(expandToggleChip, expLp);

        TextView closeBtn = makeChip("✕", false);
        closeBtn.setOnClickListener(v -> dismiss());
        header.addView(closeBtn);
        sheetCard.addView(header, new LinearLayout.LayoutParams(-1, -2));

        // 2) Status line
        statusView = new TextView(context);
        statusView.setText("拖动顶部可移动卡片 · 点快捷指令或输入提问");
        statusView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
        statusView.setTextSize(11);
        LinearLayout.LayoutParams stLp = new LinearLayout.LayoutParams(-1, -2);
        stLp.topMargin = dp(4);
        sheetCard.addView(statusView, stLp);

        // 3) Attached image preview (when cropping / screen asking)
        imagePreviewWrap = new FrameLayout(context);
        imagePreviewView = new ImageView(context);
        imagePreviewView.setScaleType(ImageView.ScaleType.CENTER_CROP);
        GradientDrawable imgClip = new GradientDrawable();
        imgClip.setCornerRadius(dp(12));
        imgClip.setColor(Color.argb(40, 0, 0, 0));
        imagePreviewWrap.setBackground(imgClip);
        imagePreviewWrap.setClipToOutline(true);
        imagePreviewWrap.addView(imagePreviewView, new FrameLayout.LayoutParams(-1, dp(92)));
        TextView clearImgBtn = makeChip("移除截图", false);
        clearImgBtn.setOnClickListener(v -> {
            clearAttachedBitmap();
            refreshImagePreview();
        });
        FrameLayout.LayoutParams clearLp = new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.END);
        clearLp.topMargin = dp(6);
        clearLp.rightMargin = dp(6);
        imagePreviewWrap.addView(clearImgBtn, clearLp);
        LinearLayout.LayoutParams imgLp = new LinearLayout.LayoutParams(-1, dp(92));
        imgLp.topMargin = dp(8);
        sheetCard.addView(imagePreviewWrap, imgLp);
        refreshImagePreview();

        // 3.5) Quick Starter Prompt Pills (1-tap ask without opening keyboard!)
        if (showStarterChips) {
            quickPromptsScroll = new HorizontalScrollView(context);
            quickPromptsScroll.setHorizontalScrollBarEnabled(false);
            LinearLayout qRow = new LinearLayout(context);
            qRow.setOrientation(LinearLayout.HORIZONTAL);
            String[][] presets = new String[][] {
                {"◎ 总结当前屏", "请提取当前画面的核心信息，用 3-5 条要点精炼总结"},
                {"译 翻译画面外文", "请识别并翻译当前画面中的外文内容为自然中文"},
                {"📋 提取数据/待办", "请提取画面中的关键数字、时间、单号或待办事项"},
                {"🛠 解释术语/报错", "请通俗解释画面中的专业术语、代码或报错原因并给建议"}
            };
            for (int i = 0; i < presets.length; i++) {
                final String pPrompt = presets[i][1];
                TextView pill = makeChip(presets[i][0], false);
                pill.setOnClickListener(v -> {
                    v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                    if (attachedBitmap == null && !includeScreen) {
                        includeScreen = true;
                        if (screenToggleChip != null) {
                            styleChip(screenToggleChip, true);
                            screenToggleChip.setText("✓ 带当前屏");
                        }
                    }
                    if (inputField != null) inputField.setText(pPrompt);
                    submitQuickAsk();
                });
                LinearLayout.LayoutParams pLp = new LinearLayout.LayoutParams(-2, -2);
                if (i < presets.length - 1) pLp.rightMargin = dp(6);
                qRow.addView(pill, pLp);
            }
            quickPromptsScroll.addView(qRow);
            LinearLayout.LayoutParams qsLp = new LinearLayout.LayoutParams(-1, -2);
            qsLp.topMargin = dp(8);
            sheetCard.addView(quickPromptsScroll, qsLp);
        }

        // 4) Scrollable answer / notification body area
        answerScroll = new ScrollView(context);
        answerScroll.setVerticalScrollBarEnabled(true);
        answerView = new TextView(context);
        answerView.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        answerView.setTextSize(13.5f);
        answerView.setLineSpacing(dp(2.5f), 1.15f);
        answerView.setTextIsSelectable(false);
        answerView.setText(showScreenToggle ? "直接点上方快捷指令，或输入任何问题交给 Astmora。" : "");
        answerScroll.addView(answerView, new ScrollView.LayoutParams(-1, -2));
        LinearLayout.LayoutParams scrollLp = new LinearLayout.LayoutParams(-1, Math.min(dp(190), screenHeight / 4));
        scrollLp.topMargin = dp(8);
        sheetCard.addView(answerScroll, scrollLp);

        // 5) AI suggested reply chips container (used for external notifications)
        suggestionContainer = new LinearLayout(context);
        suggestionContainer.setOrientation(LinearLayout.VERTICAL);
        suggestionContainer.setVisibility(View.GONE);
        LinearLayout.LayoutParams sugLp = new LinearLayout.LayoutParams(-1, -2);
        sugLp.topMargin = dp(6);
        sheetCard.addView(suggestionContainer, sugLp);

        // 6) Result action row
        resultActionsRow = new LinearLayout(context);
        resultActionsRow.setOrientation(LinearLayout.HORIZONTAL);
        resultActionsRow.setGravity(Gravity.CENTER_VERTICAL);
        resultActionsRow.setVisibility(View.GONE);
        LinearLayout.LayoutParams actLp = new LinearLayout.LayoutParams(-1, -2);
        actLp.topMargin = dp(8);
        sheetCard.addView(resultActionsRow, actLp);
        populateResultActions();

        // 7) Input row (Voice + EditText + Send/Stop)
        LinearLayout inputRow = new LinearLayout(context);
        inputRow.setOrientation(LinearLayout.HORIZONTAL);
        inputRow.setGravity(Gravity.CENTER_VERTICAL);
        inputRow.setPadding(dp(6), dp(5), dp(6), dp(5));
        inputRow.setBackground(AstmoraOverlayService.OverlayTheme.footerCard(context));

        voiceButton = makeChip("🎙", false);
        voiceButton.setOnClickListener(v -> toggleVoiceRecognition());
        LinearLayout.LayoutParams voiceLp = new LinearLayout.LayoutParams(-2, -2);
        voiceLp.rightMargin = dp(6);
        inputRow.addView(voiceButton, voiceLp);

        inputField = new EditText(context);
        inputField.setHint(
            replyItem != null && !replyItem.internal && replyItem.canDirectReply()
                ? ("直接回复 " + replyItem.appName + "…")
                : "问 Astmora…"
        );
        inputField.setHintTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
        inputField.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
        inputField.setTextSize(13);
        inputField.setBackgroundColor(Color.TRANSPARENT);
        inputField.setSingleLine(true);
        inputField.setImeOptions(EditorInfo.IME_ACTION_SEND);
        inputField.setOnClickListener(v -> enableFocusAndShowKeyboard());
        inputField.setOnFocusChangeListener((v, hasFocus) -> {
            if (hasFocus) enableFocusAndShowKeyboard();
        });
        inputField.setOnEditorActionListener((v, actionId, event) -> {
            if (actionId == EditorInfo.IME_ACTION_SEND) {
                dispatchInputSubmit(replyItem);
                return true;
            }
            return false;
        });
        inputRow.addView(inputField, new LinearLayout.LayoutParams(0, -2, 1f));

        sendButton = makeChip("发送", true);
        sendButton.setOnClickListener(v -> {
            if (activeCall != null && !activeCall.isCancelled()) {
                cancelActiveCall();
                if (statusView != null) statusView.setText("已停止生成");
                sendButton.setText("发送");
                return;
            }
            dispatchInputSubmit(replyItem);
        });
        LinearLayout.LayoutParams sendLp = new LinearLayout.LayoutParams(-2, -2);
        sendLp.leftMargin = dp(6);
        inputRow.addView(sendButton, sendLp);

        LinearLayout.LayoutParams inputRowLp = new LinearLayout.LayoutParams(-1, -2);
        inputRowLp.topMargin = dp(10);
        sheetCard.addView(inputRow, inputRowLp);

        sheetHost.addView(sheetCard, new FrameLayout.LayoutParams(cardWidth, -2));

        userBaseY = dp(72);
        activeImeHeight = 0;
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
        sheetParams.y = userBaseY;
        sheetParams.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            sheetHost.setOnApplyWindowInsetsListener((v, insets) -> {
                boolean imeShown = insets.isVisible(WindowInsets.Type.ime());
                int imeBottom = imeShown ? insets.getInsets(WindowInsets.Type.ime()).bottom : 0;
                updateImeHeight(imeBottom);
                return insets;
            });
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            try {
                sheetParams.flags |= WindowManager.LayoutParams.FLAG_BLUR_BEHIND;
                sheetParams.setBlurBehindRadius(dp(24));
            } catch (Throwable ignored) {}
        }

        try {
            windowManager.addView(sheetHost, sheetParams);
            sheetCard.setTranslationY(dp(24));
            sheetCard.setAlpha(0f);
            sheetCard.animate()
                .translationY(0f)
                .alpha(1f)
                .setDuration(220L)
                .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f))
                .start();
        } catch (Exception ignored) {
            sheetHost = null;
        }
    }

    private void populateResultActions() {
        if (resultActionsRow == null) return;
        resultActionsRow.removeAllViews();

        TextView copyBtn = makeChip("📋 复制", true);
        copyBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestAnswer)) return;
            ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) {
                String clean = OverlayMarkdownRenderer.stripMarkdown(latestAnswer);
                cm.setPrimaryClip(ClipData.newPlainText("astmora", clean));
                Toast.makeText(context, "已复制回答", Toast.LENGTH_SHORT).show();
            }
        });
        addActionWithGap(resultActionsRow, copyBtn);

        TextView burstBtn = makeChip("🔍 炸词", false);
        burstBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestAnswer)) return;
            String clean = OverlayMarkdownRenderer.stripMarkdown(latestAnswer);
            dismiss();
            if (host != null) host.onOpenSelectionSheet(clean);
        });
        addActionWithGap(resultActionsRow, burstBtn);

        TextView stashBtn = makeChip("📥 中转", false);
        stashBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestAnswer)) return;
            OverlayStashStore.addText(context, OverlayMarkdownRenderer.stripMarkdown(latestAnswer), OverlayStashStore.SOURCE_AI);
            Toast.makeText(context, "已存入中转站", Toast.LENGTH_SHORT).show();
        });
        addActionWithGap(resultActionsRow, stashBtn);

        TextView desktopBtn = makeChip("💻", false);
        desktopBtn.setOnClickListener(v -> {
            if (TextUtils.isEmpty(latestAnswer)) return;
            OverlayAgentClient.relayToDesktop(
                context,
                OverlayMarkdownRenderer.stripMarkdown(latestAnswer),
                null,
                "AI 回答",
                new OverlayAgentClient.SimpleCallback() {
                    @Override
                    public void onSuccess(String message) {
                        Toast.makeText(context, message, Toast.LENGTH_SHORT).show();
                    }

                    @Override
                    public void onError(String message) {
                        Toast.makeText(context, message, Toast.LENGTH_SHORT).show();
                    }
                }
            );
        });
        addActionWithGap(resultActionsRow, desktopBtn);

        TextView openBtn = makeChip("↗ 工作台", false);
        openBtn.setOnClickListener(v -> {
            String agent = currentAgent;
            String session = (currentSession == null || currentSession.startsWith("overlay:"))
                ? "main"
                : currentSession;
            dismiss();
            if (host != null) host.openWorkbench(agent, session);
        });
        resultActionsRow.addView(openBtn);
    }

    private void addActionWithGap(LinearLayout row, View child) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2);
        lp.rightMargin = dp(5);
        row.addView(child, lp);
    }

    private void dispatchInputSubmit(AstmoraOverlayService.OverlayNotification replyItem) {
        String text = inputField == null ? "" : inputField.getText().toString().trim();
        if (text.isEmpty()) {
            Toast.makeText(context, "请先输入内容", Toast.LENGTH_SHORT).show();
            return;
        }
        hideKeyboard();

        if (replyItem != null && !replyItem.internal && replyItem.canDirectReply()) {
            if (sendExternalRemoteReply(replyItem, text)) {
                Toast.makeText(context, "已回复 " + replyItem.appName, Toast.LENGTH_SHORT).show();
                dismiss();
            } else {
                Toast.makeText(context, "直接回复失败，已为您打开原应用", Toast.LENGTH_SHORT).show();
                dismiss();
                if (host != null) host.openNotificationOriginal(replyItem);
            }
            return;
        }

        if (replyItem != null && !replyItem.internal) {
            String contextualPrompt = "关于来自「" + replyItem.appName + "」的通知（"
                + replyItem.title + "：" + replyItem.message + "）：\n" + text;
            if (inputField != null) inputField.setText("");
            runStreamingQuery(contextualPrompt, null, null);
            return;
        }

        submitQuickAsk();
    }

    private void submitQuickAsk() {
        String rawPrompt = inputField == null ? "" : inputField.getText().toString().trim();
        if (rawPrompt.isEmpty() && attachedBitmap == null && !includeScreen) {
            Toast.makeText(context, "请输入问题或开启「带当前屏」", Toast.LENGTH_SHORT).show();
            return;
        }
        final String prompt = rawPrompt.isEmpty() ? "请帮我看看这张画面并提炼重点" : rawPrompt;
        if (inputField != null) inputField.setText("");
        if (quickPromptsScroll != null) quickPromptsScroll.setVisibility(View.GONE);

        if (attachedBitmap != null && !attachedBitmap.isRecycled()) {
            Bitmap copy = attachedBitmap.copy(Bitmap.Config.ARGB_8888, false);
            runStreamingQuery(enrichWithForegroundApp(prompt), copy, "overlay-crop.jpg");
            return;
        }

        if (includeScreen) {
            if (statusView != null) statusView.setText("正在截取当前屏幕…");
            if (sheetHost != null) sheetHost.setVisibility(View.INVISIBLE);
            main.postDelayed(() -> AstmoraAccessibilityService.captureFullScreenBitmap(
                new AstmoraAccessibilityService.BitmapCompletion() {
                    @Override
                    public void accept(Bitmap bitmap) {
                        if (sheetHost != null) sheetHost.setVisibility(View.VISIBLE);
                        setAttachedBitmap(bitmap);
                        refreshImagePreview();
                        runStreamingQuery(enrichWithForegroundApp(prompt), bitmap, "overlay-screen.jpg");
                    }

                    @Override
                    public void reject(String code) {
                        if (sheetHost != null) sheetHost.setVisibility(View.VISIBLE);
                        if (statusView != null) statusView.setText("截屏不可用，改为纯文本提问…");
                        runStreamingQuery(enrichWithForegroundApp(prompt), null, null);
                    }
                }
            ), 80L);
            return;
        }

        runStreamingQuery(enrichWithForegroundApp(prompt), null, null);
    }

    private void runStreamingQuery(String prompt, Bitmap image, String imageLabel) {
        cancelActiveCall();
        if (sendButton != null) sendButton.setText("停止");
        if (resultActionsRow != null) resultActionsRow.setVisibility(View.GONE);
        if (answerView != null) {
            answerView.setTextIsSelectable(false);
            answerView.setText("思考中…");
        }

        activeCall = OverlayAgentClient.streamChat(
            context,
            currentAgent,
            currentSession,
            prompt,
            image,
            imageLabel,
            new OverlayAgentClient.StreamCallback() {
                @Override
                public void onStatus(String status) {
                    if (activeCall != null && !TextUtils.isEmpty(activeCall.resolvedSession())) {
                        currentSession = activeCall.resolvedSession();
                    }
                    if (statusView != null) statusView.setText(status);
                }

                @Override
                public void onDelta(String fullAnswer) {
                    latestAnswer = fullAnswer;
                    if (answerView != null) {
                        answerView.setText(OverlayMarkdownRenderer.render(context, fullAnswer));
                        scrollAnswerToBottom();
                    }
                }

                @Override
                public void onDone(String finalAnswer) {
                    if (activeCall != null && !TextUtils.isEmpty(activeCall.resolvedSession())) {
                        currentSession = activeCall.resolvedSession();
                    }
                    activeCall = null;
                    latestAnswer = finalAnswer;
                    if (sendButton != null) sendButton.setText("发送");
                    if (statusView != null) statusView.setText("✓ 已完成 · 长按可自由选字或点下方炸词");
                    if (answerView != null) {
                        answerView.setText(OverlayMarkdownRenderer.render(context, finalAnswer));
                        answerView.setTextIsSelectable(true);
                        scrollAnswerToBottom();
                    }
                    if (resultActionsRow != null) resultActionsRow.setVisibility(View.VISIBLE);
                }

                @Override
                public void onError(String message) {
                    activeCall = null;
                    if (sendButton != null) sendButton.setText("发送");
                    if (statusView != null) statusView.setText("请求未完成");
                    if (answerView != null) answerView.setText(message);
                }
            }
        );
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
                        int nextY = Math.max(dp(24), Math.min(screenH - dp(220), Math.round(drag[1] - dy)));
                        sheetParams.y = nextY;
                        if (activeImeHeight <= 0) {
                            userBaseY = nextY;
                        }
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

    private void requestExternalAiSuggestions(AstmoraOverlayService.OverlayNotification item) {
        if (suggestionContainer == null) return;
        suggestionContainer.setVisibility(View.VISIBLE);
        suggestionContainer.removeAllViews();

        TextView loading = new TextView(context);
        loading.setText("✦ AI 正在拟定快捷回复…");
        loading.setTextColor(AstmoraOverlayService.OverlayTheme.brandBright(context));
        loading.setTextSize(11.5f);
        suggestionContainer.addView(loading);

        OverlayAgentClient.suggestNotificationReplies(
            context,
            item.appName,
            item.title,
            item.message,
            new OverlayAgentClient.SuggestionsCallback() {
                @Override
                public void onSuggestions(List<String> replies) {
                    if (suggestionContainer == null) return;
                    suggestionContainer.removeAllViews();
                    TextView label = new TextView(context);
                    label.setText("✦ 点击即通过 " + item.appName + " 直接回复：");
                    label.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
                    label.setTextSize(11);
                    suggestionContainer.addView(label);

                    for (String reply : replies) {
                        TextView pill = makeChip(reply, false);
                        pill.setSingleLine(false);
                        pill.setMaxLines(2);
                        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
                        lp.topMargin = dp(5);
                        pill.setOnClickListener(v -> {
                            v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                            if (sendExternalRemoteReply(item, reply)) {
                                Toast.makeText(context, "已回复：" + reply, Toast.LENGTH_SHORT).show();
                                dismiss();
                            } else {
                                Toast.makeText(context, "发送失败，已填充至输入框", Toast.LENGTH_SHORT).show();
                                if (inputField != null) {
                                    inputField.setText(reply);
                                    enableFocusAndShowKeyboard();
                                }
                            }
                        });
                        suggestionContainer.addView(pill, lp);
                    }
                }

                @Override
                public void onError(String message) {
                    if (suggestionContainer == null) return;
                    suggestionContainer.removeAllViews();
                    TextView err = new TextView(context);
                    err.setText("AI 拟回复暂不可用，可直接手打回复");
                    err.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context));
                    err.setTextSize(11);
                    suggestionContainer.addView(err);
                }
            }
        );
    }

    public static boolean sendExternalRemoteReply(
        Context context,
        AstmoraOverlayService.OverlayNotification item,
        String replyText
    ) {
        if (context == null || item == null || !item.canDirectReply() || TextUtils.isEmpty(replyText)) {
            return false;
        }
        try {
            Intent fillIn = new Intent();
            Bundle results = new Bundle();
            results.putCharSequence(item.replyRemoteInput.getResultKey(), replyText);
            RemoteInput.addResultsToIntent(new RemoteInput[] {item.replyRemoteInput}, fillIn, results);
            item.replyActionIntent.send(context, 0, fillIn);
            return true;
        } catch (PendingIntent.CanceledException | SecurityException error) {
            return false;
        } catch (Throwable error) {
            return false;
        }
    }

    private boolean sendExternalRemoteReply(AstmoraOverlayService.OverlayNotification item, String replyText) {
        return sendExternalRemoteReply(context, item, replyText);
    }

    private void toggleVoiceRecognition() {
        if (transcribingVoice) {
            return;
        }
        if (listeningVoice) {
            if (streamingVoiceSession != null) {
                streamingVoiceSession.finish();
            } else {
                stopVoiceRecognition();
            }
            return;
        }
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO)
            != PackageManager.PERMISSION_GRANTED) {
            Toast.makeText(context, "请先在系统应用权限中开启「麦克风」权限", Toast.LENGTH_SHORT).show();
            return;
        }
        if (!preferSystemSpeech) {
            startServerStreamingVoice();
            return;
        }
        startSystemSpeechRecognition();
    }

    private void startServerStreamingVoice() {
        stopVoiceRecognition();
        listeningVoice = true;
        if (voiceButton != null) {
            styleChip(voiceButton, true);
            voiceButton.setText("⏹");
        }
        if (statusView != null) statusView.setText("正在实时聆听，请说话…");

        streamingVoiceSession = StreamingVoiceSession.start(context, new StreamingVoiceListener() {
            @Override
            public void onReady() {
                listeningVoice = true;
                if (statusView != null) statusView.setText("正在实时聆听，点 ⏹ 结束发送…");
            }

            @Override
            public void onRms(float level) {}

            @Override
            public void onPartial(String text) {
                if (!TextUtils.isEmpty(text) && inputField != null) {
                    inputField.setText(text);
                    inputField.setSelection(text.length());
                }
            }

            @Override
            public void onFinalizing() {
                listeningVoice = false;
                transcribingVoice = true;
                if (voiceButton != null) {
                    styleChip(voiceButton, false);
                    voiceButton.setText("🎙");
                }
                if (statusView != null) statusView.setText("正在精修语音…");
            }

            @Override
            public void onFinal(String text) {
                streamingVoiceSession = null;
                listeningVoice = false;
                transcribingVoice = false;
                if (voiceButton != null) {
                    styleChip(voiceButton, false);
                    voiceButton.setText("🎙");
                }
                if (!TextUtils.isEmpty(text)) {
                    String spoken = text.trim();
                    if (inputField != null) {
                        inputField.setText(spoken);
                        inputField.setSelection(spoken.length());
                    }
                    submitQuickAsk();
                } else if (statusView != null) {
                    statusView.setText("未识别到语音内容，可重试或直接输入");
                }
            }

            @Override
            public void onUnavailable(String reason) {
                streamingVoiceSession = null;
                listeningVoice = false;
                transcribingVoice = false;
                if (voiceButton != null) {
                    styleChip(voiceButton, false);
                    voiceButton.setText("🎙");
                }
                if (SpeechRecognizer.isRecognitionAvailable(context)) {
                    preferSystemSpeech = true;
                    startSystemSpeechRecognition();
                } else if (statusView != null) {
                    statusView.setText(TextUtils.isEmpty(reason) ? "服务端未启用 ASR" : reason);
                }
            }

            @Override
            public void onError(String message) {
                streamingVoiceSession = null;
                listeningVoice = false;
                transcribingVoice = false;
                if (voiceButton != null) {
                    styleChip(voiceButton, false);
                    voiceButton.setText("🎙");
                }
                if (statusView != null) {
                    statusView.setText(TextUtils.isEmpty(message) ? "语音转写失败，请重试" : message);
                }
            }
        });
    }

    private void startSystemSpeechRecognition() {
        if (!SpeechRecognizer.isRecognitionAvailable(context)) {
            Toast.makeText(context, "当前系统未安装语音识别服务", Toast.LENGTH_SHORT).show();
            return;
        }
        try {
            stopVoiceRecognition();
            speechRecognizer = SpeechRecognizer.createSpeechRecognizer(context);
            speechRecognizer.setRecognitionListener(new RecognitionListener() {
                @Override
                public void onReadyForSpeech(Bundle params) {
                    listeningVoice = true;
                    if (voiceButton != null) {
                        styleChip(voiceButton, true);
                        voiceButton.setText("⏹");
                    }
                    if (statusView != null) statusView.setText("正在聆听，请说话…");
                }

                @Override
                public void onBeginningOfSpeech() {}

                @Override
                public void onRmsChanged(float rmsdB) {}

                @Override
                public void onBufferReceived(byte[] buffer) {}

                @Override
                public void onEndOfSpeech() {
                    if (statusView != null) statusView.setText("正在识别语音…");
                }

                @Override
                public void onError(int error) {
                    stopVoiceRecognition();
                    if (statusView != null) statusView.setText("未听清，可重试或直接输入");
                }

                @Override
                public void onResults(Bundle results) {
                    stopVoiceRecognition();
                    ArrayList<String> matches = results == null
                        ? null
                        : results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if (matches != null && !matches.isEmpty() && !TextUtils.isEmpty(matches.get(0))) {
                        String spoken = matches.get(0).trim();
                        if (inputField != null) {
                            inputField.setText(spoken);
                            inputField.setSelection(spoken.length());
                        }
                        submitQuickAsk();
                    }
                }

                @Override
                public void onPartialResults(Bundle partialResults) {
                    ArrayList<String> matches = partialResults == null
                        ? null
                        : partialResults.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if (matches != null && !matches.isEmpty() && inputField != null) {
                        inputField.setText(matches.get(0));
                        inputField.setSelection(inputField.getText().length());
                    }
                }

                @Override
                public void onEvent(int eventType, Bundle params) {}
            });
            Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH);
            intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM);
            intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE, Locale.CHINA.toLanguageTag());
            intent.putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true);
            speechRecognizer.startListening(intent);
        } catch (Exception error) {
            stopVoiceRecognition();
            Toast.makeText(context, "语音识别启动失败", Toast.LENGTH_SHORT).show();
        }
    }

    private void stopVoiceRecognition() {
        listeningVoice = false;
        transcribingVoice = false;
        if (streamingVoiceSession != null) {
            try {
                streamingVoiceSession.cancel();
            } catch (Exception ignored) {}
            streamingVoiceSession = null;
        }
        if (voiceButton != null) {
            styleChip(voiceButton, false);
            voiceButton.setText("🎙");
        }
        if (speechRecognizer != null) {
            try {
                speechRecognizer.cancel();
                speechRecognizer.destroy();
            } catch (Exception ignored) {}
            speechRecognizer = null;
        }
    }

    public void onImeTopChanged(int imeTop) {
        if (sheetHost == null) return;
        int screenH = context.getResources().getDisplayMetrics().heightPixels;
        int imeH = (imeTop > 0 && imeTop < screenH) ? Math.max(0, screenH - imeTop) : 0;
        updateImeHeight(imeH);
    }

    private void updateImeHeight(int nextImeHeight) {
        int clamped = Math.max(0, nextImeHeight);
        if (Math.abs(clamped - activeImeHeight) < dp(4) && (clamped > 0) == (activeImeHeight > 0)) {
            return;
        }
        activeImeHeight = clamped;
        applyImeLiftAndAnswerHeight();
    }

    private void applyImeLiftAndAnswerHeight() {
        if (sheetHost == null || sheetParams == null) return;
        int screenH = context.getResources().getDisplayMetrics().heightPixels;
        int targetBottomY = activeImeHeight > 0
            ? Math.max(userBaseY, activeImeHeight + dp(8))
            : userBaseY;
        sheetParams.y = Math.max(dp(24), Math.min(screenH - dp(180), targetBottomY));

        if (answerScroll != null) {
            int prevH = answerScroll.getHeight();
            int desiredH = expandedHeight
                ? Math.min(dp(380), Math.round(screenH * 0.48f))
                : Math.min(dp(190), screenH / 4);
            // 确保整张轻聊卡连同聊天记录整体被输入法顶起后，顶部不超出状态栏安全区
            int maxCardSpace = Math.max(dp(168), screenH - sheetParams.y - dp(36));
            int chromeHeight = dp(imagePreviewWrap != null && imagePreviewWrap.getVisibility() == View.VISIBLE ? 236 : 144);
            int maxScrollH = Math.max(dp(84), maxCardSpace - chromeHeight);
            int finalScrollH = Math.min(desiredH, maxScrollH);
            LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) answerScroll.getLayoutParams();
            if (lp.height != finalScrollH) {
                lp.height = finalScrollH;
                answerScroll.setLayoutParams(lp);
                if (prevH > finalScrollH) {
                    final int delta = prevH - finalScrollH;
                    answerScroll.post(() -> {
                        if (answerScroll != null) answerScroll.scrollBy(0, delta);
                    });
                }
            }
        }
        if (sheetHost.isAttachedToWindow()) {
            try {
                windowManager.updateViewLayout(sheetHost, sheetParams);
            } catch (Exception ignored) {}
        }
    }

    private void enableFocusAndShowKeyboard() {
        if (sheetHost == null || sheetParams == null || inputField == null) return;
        if (!focusableEnabled) {
            focusableEnabled = true;
            sheetParams.flags &= ~WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
            try {
                windowManager.updateViewLayout(sheetHost, sheetParams);
            } catch (Exception ignored) {}
        }
        inputField.requestFocus();
        main.postDelayed(() -> {
            if (inputField == null) return;
            InputMethodManager imm = (InputMethodManager) context.getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.showSoftInput(inputField, InputMethodManager.SHOW_IMPLICIT);
            }
        }, 50L);
    }

    private void hideKeyboard() {
        if (inputField != null) {
            InputMethodManager imm = (InputMethodManager) context.getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.hideSoftInputFromWindow(inputField.getWindowToken(), 0);
            }
        }
        if (focusableEnabled && sheetHost != null && sheetParams != null) {
            focusableEnabled = false;
            sheetParams.flags |= WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
            updateImeHeight(0);
            try {
                windowManager.updateViewLayout(sheetHost, sheetParams);
            } catch (Exception ignored) {}
        }
    }

    private void cancelActiveCall() {
        if (activeCall != null) {
            activeCall.cancel();
            activeCall = null;
        }
    }

    private void setAttachedBitmap(Bitmap source) {
        clearAttachedBitmap();
        if (source != null && !source.isRecycled()) {
            try {
                attachedBitmap = source.copy(Bitmap.Config.ARGB_8888, false);
            } catch (Throwable ignored) {
                attachedBitmap = null;
            }
        }
    }

    private void clearAttachedBitmap() {
        if (attachedBitmap != null && !attachedBitmap.isRecycled()) {
            attachedBitmap.recycle();
        }
        attachedBitmap = null;
    }

    private void refreshImagePreview() {
        if (imagePreviewWrap == null || imagePreviewView == null) return;
        if (attachedBitmap != null && !attachedBitmap.isRecycled()) {
            imagePreviewView.setImageBitmap(attachedBitmap);
            imagePreviewWrap.setVisibility(View.VISIBLE);
        } else {
            imagePreviewView.setImageDrawable(null);
            imagePreviewWrap.setVisibility(View.GONE);
        }
    }

    private String enrichWithForegroundApp(String prompt) {
        String fgPkg = AstmoraAccessibilityService.currentForegroundPackage();
        if (TextUtils.isEmpty(fgPkg) || context.getPackageName().equals(fgPkg)) {
            return prompt;
        }
        return prompt + "\n（当前手机前台应用包名：" + fgPkg + "）";
    }

    private void scrollAnswerToBottom() {
        if (answerScroll != null) {
            answerScroll.post(() -> {
                if (answerScroll != null) answerScroll.fullScroll(View.FOCUS_DOWN);
            });
        }
    }

    private TextView makeChip(String text, boolean filled) {
        TextView tv = new TextView(context);
        tv.setText(text);
        tv.setTextSize(11.5f);
        tv.setPadding(dp(9), dp(5), dp(9), dp(5));
        tv.setGravity(Gravity.CENTER);
        styleChip(tv, filled);
        return tv;
    }

    private void styleChip(TextView tv, boolean filled) {
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(11));
        if (filled) {
            bg.setColor(AstmoraOverlayService.OverlayTheme.brand(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.onBrand(context));
            tv.getPaint().setFakeBoldText(true);
        } else {
            bg.setColor(AstmoraOverlayService.OverlayTheme.dark(context)
                ? Color.argb(56, 255, 255, 255)
                : Color.argb(150, 232, 236, 234));
            bg.setStroke(1, AstmoraOverlayService.OverlayTheme.border(context));
            tv.setTextColor(AstmoraOverlayService.OverlayTheme.sidebarForeground(context));
            tv.getPaint().setFakeBoldText(false);
        }
        tv.setBackground(bg);
    }

    private int dp(float value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }
}
