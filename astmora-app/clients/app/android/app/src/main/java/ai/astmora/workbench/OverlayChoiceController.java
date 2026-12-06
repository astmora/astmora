package ai.astmora.workbench;

import android.content.Context;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;

/**
 * 后台智能体需要用户拍板时弹出的安卓全局悬浮选择卡片（仅当用户不在 Astmora 聊天窗口前，或显式 delivery=overlay 时弹出）。
 * 支持单选一键提交、多选勾选确认、可选自定义补充、外点/返回键关闭，以及跨端同步自动销毁。
 */
public final class OverlayChoiceController {

    private static final MediaType JSON_MEDIA = MediaType.get("application/json; charset=utf-8");

    private final Context context;
    private final WindowManager windows;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService io = Executors.newSingleThreadExecutor();
    private final OkHttpClient http = new OkHttpClient.Builder()
        .connectTimeout(6, TimeUnit.SECONDS)
        .readTimeout(12, TimeUnit.SECONDS)
        .writeTimeout(12, TimeUnit.SECONDS)
        .build();

    private View rootView;
    private String activeChoiceId = "";
    private boolean submitting = false;

    public OverlayChoiceController(Context context, WindowManager windows) {
        this.context = context.getApplicationContext();
        this.windows = windows;
    }

    public void show(JSONObject choiceJson) {
        if (choiceJson == null) return;
        main.post(() -> showOnMain(choiceJson));
    }

    public void dismissIfMatching(String choiceId) {
        main.post(() -> {
            if (rootView == null) return;
            if (choiceId == null || choiceId.isEmpty() || choiceId.equals(activeChoiceId)) {
                dismissImmediate();
            }
        });
    }

    public void destroy() {
        main.post(this::dismissImmediate);
        io.shutdownNow();
    }

    private void dismissImmediate() {
        View view = rootView;
        rootView = null;
        activeChoiceId = "";
        submitting = false;
        if (view != null) {
            try {
                windows.removeViewImmediate(view);
            } catch (Exception ignored) {
            }
        }
    }

    private void showOnMain(JSONObject choice) {
        String id = choice.optString("id", "").trim();
        String title = choice.optString("title", "请选择").trim();
        String prompt = choice.optString("prompt", "").trim();
        String agentName = choice.optString("agent_name", "").trim();
        String mode = "multi".equals(choice.optString("mode")) ? "multi" : "single";
        boolean allowCustom = choice.optBoolean("allow_custom", true);
        JSONArray optionsArr = choice.optJSONArray("options");
        if (id.isEmpty() || optionsArr == null || optionsArr.length() == 0) return;

        dismissImmediate();
        activeChoiceId = id;
        submitting = false;

        boolean dark = (context.getResources().getConfiguration().uiMode
            & android.content.res.Configuration.UI_MODE_NIGHT_MASK)
            == android.content.res.Configuration.UI_MODE_NIGHT_YES;
        int bgCard = dark ? Color.parseColor("#F5171A20") : Color.parseColor("#FAFFFFFF");
        int borderCard = dark ? Color.parseColor("#33FFFFFF") : Color.parseColor("#22000000");
        int fgPrimary = dark ? Color.parseColor("#F3F4F6") : Color.parseColor("#111827");
        int fgMuted = dark ? Color.parseColor("#9CA3AF") : Color.parseColor("#6B7280");
        int bgOption = dark ? Color.parseColor("#1CFFFFFF") : Color.parseColor("#0D000000");
        int bgOptionActive = dark ? Color.parseColor("#383B82F6") : Color.parseColor("#222563EB");
        int borderOptionActive = Color.parseColor("#60A5FA");
        int accent = Color.parseColor("#3B82F6");

        FrameLayout backdrop = new FrameLayout(context) {
            @Override
            public boolean dispatchKeyEvent(KeyEvent event) {
                if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
                    dismissImmediate();
                    return true;
                }
                return super.dispatchKeyEvent(event);
            }
        };
        backdrop.setBackgroundColor(Color.parseColor("#55000000"));
        backdrop.setClickable(true);
        backdrop.setFocusable(true);
        backdrop.setFocusableInTouchMode(true);
        backdrop.setOnClickListener(v -> dismissImmediate());

        LinearLayout card = new LinearLayout(context);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setClickable(true);
        card.setPadding(dp(16), dp(14), dp(16), dp(14));
        GradientDrawable cardBg = new GradientDrawable();
        cardBg.setColor(bgCard);
        cardBg.setCornerRadius(dp(18));
        cardBg.setStroke(dp(1), borderCard);
        card.setBackground(cardBg);

        FrameLayout.LayoutParams cardLp = new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            Gravity.BOTTOM
        );
        cardLp.leftMargin = dp(12);
        cardLp.rightMargin = dp(12);
        cardLp.bottomMargin = dp(28);
        backdrop.addView(card, cardLp);

        // Header row
        LinearLayout header = new LinearLayout(context);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        card.addView(header);

        LinearLayout titleWrap = new LinearLayout(context);
        titleWrap.setOrientation(LinearLayout.VERTICAL);
        header.addView(titleWrap, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        if (!agentName.isEmpty()) {
            TextView badge = new TextView(context);
            badge.setText(agentName + " · 需要你确认");
            badge.setTextColor(accent);
            badge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
            badge.setTypeface(Typeface.DEFAULT_BOLD);
            titleWrap.addView(badge);
        }

        TextView titleView = new TextView(context);
        titleView.setText(title);
        titleView.setTextColor(fgPrimary);
        titleView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        titleView.setTypeface(Typeface.DEFAULT_BOLD);
        titleWrap.addView(titleView);

        TextView closeBtn = new TextView(context);
        closeBtn.setText("稍后");
        closeBtn.setTextColor(fgMuted);
        closeBtn.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        closeBtn.setPadding(dp(10), dp(6), dp(6), dp(6));
        closeBtn.setOnClickListener(v -> dismissImmediate());
        header.addView(closeBtn);

        if (!prompt.isEmpty()) {
            TextView promptView = new TextView(context);
            promptView.setText(prompt);
            promptView.setTextColor(fgMuted);
            promptView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
            LinearLayout.LayoutParams pLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            pLp.topMargin = dp(6);
            card.addView(promptView, pLp);
        }

        // Options list inside bounded scroll view
        ScrollView scroll = new ScrollView(context);
        LinearLayout optionsCol = new LinearLayout(context);
        optionsCol.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(optionsCol);
        LinearLayout.LayoutParams scrollLp = new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        scrollLp.topMargin = dp(10);
        card.addView(scroll, scrollLp);

        final Set<String> selectedIds = new LinkedHashSet<>();
        final boolean isMulti = "multi".equals(mode);
        final List<Runnable> refreshOptionStyles = new ArrayList<>();

        for (int i = 0; i < optionsArr.length(); i++) {
            JSONObject opt = optionsArr.optJSONObject(i);
            if (opt == null) continue;
            final String optId = opt.optString("id", "opt-" + (i + 1));
            final String label = opt.optString("label", "");
            final String desc = opt.optString("desc", "");
            final boolean recommended = opt.optBoolean("recommended", false);
            if (label.isEmpty()) continue;

            LinearLayout row = new LinearLayout(context);
            row.setOrientation(LinearLayout.VERTICAL);
            row.setPadding(dp(12), dp(10), dp(12), dp(10));
            LinearLayout.LayoutParams rLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            if (i > 0) rLp.topMargin = dp(8);

            TextView lbl = new TextView(context);
            lbl.setText(recommended ? label + "  · 推荐" : label);
            lbl.setTextColor(fgPrimary);
            lbl.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
            lbl.setTypeface(Typeface.DEFAULT_BOLD);
            row.addView(lbl);

            if (!desc.isEmpty()) {
                TextView d = new TextView(context);
                d.setText(desc);
                d.setTextColor(fgMuted);
                d.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
                d.setMaxLines(2);
                d.setEllipsize(TextUtils.TruncateAt.END);
                LinearLayout.LayoutParams dLp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                dLp.topMargin = dp(2);
                row.addView(d, dLp);
            }

            Runnable applyStyle = () -> {
                boolean active = selectedIds.contains(optId);
                GradientDrawable d = new GradientDrawable();
                d.setCornerRadius(dp(12));
                if (active) {
                    d.setColor(bgOptionActive);
                    d.setStroke(dp(1), borderOptionActive);
                } else if (recommended) {
                    d.setColor(bgOption);
                    d.setStroke(dp(1), Color.parseColor("#553B82F6"));
                } else {
                    d.setColor(bgOption);
                }
                row.setBackground(d);
            };
            applyStyle.run();
            refreshOptionStyles.add(applyStyle);

            row.setOnClickListener(v -> {
                if (submitting) return;
                if (!isMulti) {
                    List<String> one = new ArrayList<>();
                    one.add(optId);
                    submitAnswer(id, one, "");
                } else {
                    if (selectedIds.contains(optId)) selectedIds.remove(optId);
                    else selectedIds.add(optId);
                    for (Runnable r : refreshOptionStyles) r.run();
                }
            });
            optionsCol.addView(row, rLp);
        }

        // Custom input / confirm row
        EditText customInput = null;
        if (allowCustom || isMulti) {
            LinearLayout footer = new LinearLayout(context);
            footer.setOrientation(LinearLayout.HORIZONTAL);
            footer.setGravity(Gravity.CENTER_VERTICAL);
            LinearLayout.LayoutParams fLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            fLp.topMargin = dp(10);
            card.addView(footer, fLp);

            if (allowCustom) {
                customInput = new EditText(context);
                customInput.setHint("其他想法，直接输入一句…");
                customInput.setHintTextColor(fgMuted);
                customInput.setTextColor(fgPrimary);
                customInput.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
                customInput.setSingleLine(true);
                customInput.setPadding(dp(10), dp(8), dp(10), dp(8));
                GradientDrawable inBg = new GradientDrawable();
                inBg.setColor(bgOption);
                inBg.setCornerRadius(dp(10));
                customInput.setBackground(inBg);
                footer.addView(customInput, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));
            } else {
                footer.addView(new View(context), new LinearLayout.LayoutParams(0, 1, 1f));
            }

            final EditText inputRef = customInput;
            TextView confirmBtn = new TextView(context);
            confirmBtn.setText("确认");
            confirmBtn.setTextColor(Color.WHITE);
            confirmBtn.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
            confirmBtn.setTypeface(Typeface.DEFAULT_BOLD);
            confirmBtn.setPadding(dp(16), dp(9), dp(16), dp(9));
            GradientDrawable btnBg = new GradientDrawable();
            btnBg.setColor(accent);
            btnBg.setCornerRadius(dp(10));
            confirmBtn.setBackground(btnBg);
            LinearLayout.LayoutParams bLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            bLp.leftMargin = dp(8);
            confirmBtn.setOnClickListener(v -> {
                if (submitting) return;
                String custom = inputRef == null ? "" : inputRef.getText().toString().trim();
                if (selectedIds.isEmpty() && custom.isEmpty()) {
                    Toast.makeText(context, "请先选择一个选项或输入内容", Toast.LENGTH_SHORT).show();
                    return;
                }
                submitAnswer(id, new ArrayList<>(selectedIds), custom);
            });
            footer.addView(confirmBtn, bLp);
        }

        int overlayType = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
            ? WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
            : WindowManager.LayoutParams.TYPE_PHONE;
        WindowManager.LayoutParams lp = new WindowManager.LayoutParams(
            WindowManager.LayoutParams.MATCH_PARENT,
            WindowManager.LayoutParams.MATCH_PARENT,
            overlayType,
            WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                | WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH,
            PixelFormat.TRANSLUCENT
        );
        lp.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE;
        try {
            windows.addView(backdrop, lp);
            rootView = backdrop;
        } catch (Exception ignored) {
            activeChoiceId = "";
        }
    }

    private void submitAnswer(String choiceId, List<String> selectedIds, String customText) {
        submitting = true;
        io.execute(() -> {
            boolean ok = false;
            try {
                JSONObject body = new JSONObject();
                JSONArray arr = new JSONArray();
                for (String s : selectedIds) arr.put(s);
                body.put("selected_ids", arr);
                body.put("custom_text", customText == null ? "" : customText);

                ServerEndpointStore.init(context);
                List<String> bases = new ArrayList<>();
                for (ServerEndpoint ep : ServerEndpointStore.INSTANCE.candidateEndpoints(context)) {
                    if (ep != null && ep.getBaseUrl() != null && !ep.getBaseUrl().trim().isEmpty()) {
                        bases.add(ep.getBaseUrl().trim());
                    }
                }
                if (bases.isEmpty()) {
                    String fallback = ServerEndpointStore.INSTANCE.activeBaseUrl(context);
                    if (fallback != null && !fallback.trim().isEmpty()) bases.add(fallback.trim());
                }
                for (String base : bases) {
                    String clean = base.endsWith("/") ? base.substring(0, base.length() - 1) : base;
                    Request req = new Request.Builder()
                        .url(clean + "/api/choices/" + choiceId + "/answer")
                        .post(RequestBody.create(body.toString(), JSON_MEDIA))
                        .build();
                    try (Response resp = http.newCall(req).execute()) {
                        if (resp.isSuccessful()) {
                            ok = true;
                            break;
                        }
                    } catch (Exception ignored) {
                    }
                }
            } catch (Exception ignored) {
            }
            final boolean success = ok;
            main.post(() -> {
                if (success) {
                    Toast.makeText(context, "✓ 已提交选择", Toast.LENGTH_SHORT).show();
                    dismissImmediate();
                } else {
                    submitting = false;
                    Toast.makeText(context, "提交失败，请检查网络连接", Toast.LENGTH_SHORT).show();
                }
            });
        });
    }

    private int dp(int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }
}
