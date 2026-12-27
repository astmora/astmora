package ai.astmora.workbench;

import android.content.Context;
import android.content.SharedPreferences;
import android.text.TextUtils;

import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/**
 * 悬浮副驾驶偏好与手势映射存储。
 */
public final class OverlayPreferences {
    public static final String PREFS = "astmora_device_overlay";

    // Gesture action identifiers
    public static final String ACTION_RECENTS = "recents";
    public static final String ACTION_BACK = "back";
    public static final String ACTION_HOME = "home";
    public static final String ACTION_LOCK = "lock";
    public static final String ACTION_NOTIFICATIONS = "notifications";
    public static final String ACTION_HIDE = "hide";
    public static final String ACTION_QUICK_ASK = "quick_ask";
    public static final String ACTION_SCREEN_INSPECT = "screen_inspect";
    public static final String ACTION_REGION_CROP = "region_crop";
    public static final String ACTION_SIDEBAR = "sidebar";
    public static final String ACTION_LIVE_PET = "live_pet";
    public static final String ACTION_HUB = ACTION_LIVE_PET;
    public static final String ACTION_NONE = "none";

    // Gesture preference keys
    public static final String KEY_TAP = "gesture_single_tap";
    public static final String KEY_DOUBLE_TAP = "gesture_double_tap";
    public static final String KEY_SWIPE_UP = "gesture_swipe_up";
    public static final String KEY_SWIPE_DOWN = "gesture_swipe_down";
    public static final String KEY_SWIPE_INWARD = "gesture_swipe_inward";
    public static final String KEY_SWIPE_OUTWARD = "gesture_swipe_outward";

    // Copilot feature keys
    private static final String KEY_QUICK_ASK_AGENT = "quick_ask_agent";
    private static final String KEY_CLIPBOARD_HINT = "clipboard_intent_hint";
    private static final String KEY_SENSITIVE_APPROVAL = "autopilot_sensitive_approval";
    private static final String KEY_FULLSCREEN_GUARD = "fullscreen_anti_misclick";
    private static final String KEY_PINNED_APPS = "sidebar_pinned_apps";
    private static final String KEY_RECENT_APPS = "sidebar_recent_apps";
    private static final String KEY_SIDEBAR_ALL_APPS = "sidebar_show_all_apps";
    private static final String KEY_CORE_ROBOT_ENABLED = "shaniu_pet_enabled";
    private static final String KEY_MIGRATION_TAP_ARC_V1 = "gesture_tap_arc_double_recents_v1";
    private static final String KEY_MIGRATION_TAP_RECENTS_DOUBLE_ARC_V2 = "gesture_tap_recents_double_arc_v2";

    private OverlayPreferences() {}

    private static SharedPreferences prefs(Context context) {
        SharedPreferences sp = context.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        if (!sp.getBoolean(KEY_MIGRATION_TAP_RECENTS_DOUBLE_ARC_V2, false)) {
            String curTap = sp.getString(KEY_TAP, null);
            String curDouble = sp.getString(KEY_DOUBLE_TAP, null);
            String nextTap = !TextUtils.isEmpty(curDouble) ? curDouble : ACTION_RECENTS;
            String nextDouble = !TextUtils.isEmpty(curTap) ? curTap : ACTION_SIDEBAR;
            if (TextUtils.isEmpty(curTap) && TextUtils.isEmpty(curDouble)) {
                nextTap = ACTION_RECENTS;
                nextDouble = ACTION_SIDEBAR;
            }
            sp.edit()
                .putString(KEY_TAP, nextTap)
                .putString(KEY_DOUBLE_TAP, nextDouble)
                .putBoolean(KEY_MIGRATION_TAP_ARC_V1, true)
                .putBoolean(KEY_MIGRATION_TAP_RECENTS_DOUBLE_ARC_V2, true)
                .apply();
        }
        return sp;
    }

    public static String getGestureAction(Context context, String key) {
        String fallback = defaultActionFor(key);
        if (context == null) return fallback;
        String stored = prefs(context).getString(key, fallback);
        return TextUtils.isEmpty(stored) ? fallback : stored;
    }

    public static void setGestureAction(Context context, String key, String action) {
        if (context == null || TextUtils.isEmpty(key)) return;
        String safe = TextUtils.isEmpty(action) ? defaultActionFor(key) : action.trim();
        prefs(context).edit().putString(key, safe).apply();
    }

    public static String defaultActionFor(String key) {
        if (KEY_TAP.equals(key)) return ACTION_RECENTS;
        if (KEY_DOUBLE_TAP.equals(key)) return ACTION_SIDEBAR;
        if (KEY_SWIPE_UP.equals(key)) return ACTION_HOME;
        if (KEY_SWIPE_DOWN.equals(key)) return ACTION_LOCK;
        if (KEY_SWIPE_INWARD.equals(key)) return ACTION_BACK;
        if (KEY_SWIPE_OUTWARD.equals(key)) return ACTION_HIDE;
        return ACTION_NONE;
    }

    public static String actionLabel(String action) {
        if (ACTION_RECENTS.equals(action)) return "最近任务";
        if (ACTION_BACK.equals(action)) return "返回";
        if (ACTION_HOME.equals(action)) return "返回桌面";
        if (ACTION_LOCK.equals(action)) return "锁屏";
        if (ACTION_NOTIFICATIONS.equals(action)) return "下拉通知栏";
        if (ACTION_HIDE.equals(action)) return "贴边半隐";
        if (ACTION_QUICK_ASK.equals(action)) return "AI 轻聊";
        if (ACTION_SCREEN_INSPECT.equals(action)) return "看当前屏";
        if (ACTION_REGION_CROP.equals(action)) return "区域框选";
        if (ACTION_SIDEBAR.equals(action)) return "半弧应用圈";
        if (ACTION_LIVE_PET.equals(action)) return "智能中枢";
        return "无";
    }

    public static String quickAskAgent(Context context) {
        if (context == null) return "intelligence-hub";
        String stored = prefs(context).getString(KEY_QUICK_ASK_AGENT, "intelligence-hub");
        if (stored == null || stored.trim().isEmpty() || "personal-assistant".equals(stored.trim())) {
            return "intelligence-hub";
        }
        return stored.trim();
    }

    public static void setQuickAskAgent(Context context, String agentId) {
        if (context == null) return;
        String safe = agentId == null || agentId.trim().isEmpty() ? "personal-assistant" : agentId.trim();
        prefs(context).edit().putString(KEY_QUICK_ASK_AGENT, safe).apply();
    }

    public static String quickAskSession(Context context) {
        return "main";
    }

    public static boolean isClipboardHintEnabled(Context context) {
        return context == null || prefs(context).getBoolean(KEY_CLIPBOARD_HINT, true);
    }

    public static void setClipboardHintEnabled(Context context, boolean enabled) {
        if (context == null) return;
        prefs(context).edit().putBoolean(KEY_CLIPBOARD_HINT, enabled).apply();
    }

    public static boolean isSensitiveApprovalEnabled(Context context) {
        return context == null || prefs(context).getBoolean(KEY_SENSITIVE_APPROVAL, true);
    }

    public static void setSensitiveApprovalEnabled(Context context, boolean enabled) {
        if (context == null) return;
        prefs(context).edit().putBoolean(KEY_SENSITIVE_APPROVAL, enabled).apply();
    }

    public static boolean isFullscreenGuardEnabled(Context context) {
        return context == null || prefs(context).getBoolean(KEY_FULLSCREEN_GUARD, true);
    }

    public static void setFullscreenGuardEnabled(Context context, boolean enabled) {
        if (context == null) return;
        prefs(context).edit().putBoolean(KEY_FULLSCREEN_GUARD, enabled).apply();
    }

    public static boolean isSidebarShowingAllApps(Context context) {
        return context != null && prefs(context).getBoolean(KEY_SIDEBAR_ALL_APPS, false);
    }

    public static void setSidebarShowingAllApps(Context context, boolean showAll) {
        if (context == null) return;
        prefs(context).edit().putBoolean(KEY_SIDEBAR_ALL_APPS, showAll).apply();
    }

    public static boolean isCoreRobotEnabled(Context context) {
        return context == null || prefs(context).getBoolean(KEY_CORE_ROBOT_ENABLED, true);
    }

    public static void setCoreRobotEnabled(Context context, boolean enabled) {
        if (context == null) return;
        prefs(context).edit().putBoolean(KEY_CORE_ROBOT_ENABLED, enabled).apply();
    }

    public static List<String> pinnedPackages(Context context) {
        return readOrderedList(context, KEY_PINNED_APPS);
    }

    public static boolean isPackagePinned(Context context, String packageName) {
        if (context == null || TextUtils.isEmpty(packageName)) return false;
        return pinnedPackages(context).contains(packageName);
    }

    public static void setPinnedPackages(Context context, List<String> packages) {
        if (context == null) return;
        List<String> cleaned = new ArrayList<>();
        if (packages != null) {
            for (String pkg : packages) {
                if (pkg == null) continue;
                String trimmed = pkg.trim();
                if (!trimmed.isEmpty() && !cleaned.contains(trimmed)) {
                    cleaned.add(trimmed);
                    if (cleaned.size() >= 20) break;
                }
            }
        }
        writeOrderedList(context, KEY_PINNED_APPS, cleaned);
    }

    public static boolean togglePinnedPackage(Context context, String packageName) {
        if (context == null || TextUtils.isEmpty(packageName)) return false;
        List<String> current = new ArrayList<>(pinnedPackages(context));
        boolean nowPinned;
        if (current.contains(packageName)) {
            current.remove(packageName);
            nowPinned = false;
        } else {
            current.add(0, packageName);
            while (current.size() > 20) {
                current.remove(current.size() - 1);
            }
            nowPinned = true;
        }
        writeOrderedList(context, KEY_PINNED_APPS, current);
        return nowPinned;
    }

    public static List<String> recentPackages(Context context) {
        return readOrderedList(context, KEY_RECENT_APPS);
    }

    public static void recordRecentPackage(Context context, String packageName) {
        if (context == null || TextUtils.isEmpty(packageName)) return;
        List<String> current = new ArrayList<>(recentPackages(context));
        current.remove(packageName);
        current.add(0, packageName);
        while (current.size() > 16) {
            current.remove(current.size() - 1);
        }
        writeOrderedList(context, KEY_RECENT_APPS, current);
    }

    private static List<String> readOrderedList(Context context, String key) {
        List<String> out = new ArrayList<>();
        if (context == null) return out;
        String raw = prefs(context).getString(key, "");
        if (TextUtils.isEmpty(raw)) return out;
        Set<String> seen = new LinkedHashSet<>();
        for (String part : raw.split("\n")) {
            String trimmed = part.trim();
            if (!trimmed.isEmpty() && seen.add(trimmed)) {
                out.add(trimmed);
            }
        }
        return out;
    }

    private static void writeOrderedList(Context context, String key, List<String> items) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < items.size(); i++) {
            if (i > 0) sb.append('\n');
            sb.append(items.get(i));
        }
        prefs(context).edit().putString(key, sb.toString()).apply();
    }
}
