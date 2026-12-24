package ai.astmora.workbench;

import android.app.Notification;
import android.content.ComponentName;
import android.content.Context;
import android.provider.Settings;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;
import android.text.TextUtils;

import java.util.Collections;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArraySet;

/**
 * 标准 Android NotificationListenerService。
 * 绝不弹窗打扰日常使用，仅在用户授权后为 Astmora 系统桌面提供静默的应用未读角标计数。
 */
public class AstmoraNotificationListenerService extends NotificationListenerService {
    public interface BadgeListener {
        void onBadgesChanged(Map<String, Integer> countsByPackage);
    }

    private static final String PREFS = "astmora_device_overlay";
    private static final String KEY_SYSTEM_CAPSULE = "system_notif_capsule";

    private static volatile Map<String, Integer> badgeCounts = Collections.emptyMap();
    private static final CopyOnWriteArraySet<BadgeListener> badgeListeners = new CopyOnWriteArraySet<>();

    public static boolean enabled(Context context) {
        if (context == null) return false;
        String flat = Settings.Secure.getString(
            context.getContentResolver(),
            "enabled_notification_listeners"
        );
        if (TextUtils.isEmpty(flat)) return false;
        ComponentName target = new ComponentName(context, AstmoraNotificationListenerService.class);
        String[] entries = flat.split(":");
        for (String entry : entries) {
            ComponentName parsed = ComponentName.unflattenFromString(entry);
            if (target.equals(parsed)) return true;
        }
        return false;
    }

    public static Map<String, Integer> currentBadgeCounts() {
        return badgeCounts;
    }

    public static void addBadgeListener(BadgeListener listener) {
        if (listener == null) return;
        badgeListeners.add(listener);
        listener.onBadgesChanged(badgeCounts);
    }

    public static void removeBadgeListener(BadgeListener listener) {
        if (listener == null) return;
        badgeListeners.remove(listener);
    }

    public static boolean isSystemCapsuleEnabled(Context context) {
        return false;
    }

    public static void setSystemCapsuleEnabled(Context context, boolean enabled) {
        if (context == null) return;
        context.getSharedPreferences(PREFS, MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_SYSTEM_CAPSULE, false)
            .apply();
    }

    @Override
    public void onListenerConnected() {
        super.onListenerConnected();
        refreshActiveBadges();
    }

    @Override
    public void onNotificationPosted(StatusBarNotification sbn) {
        refreshActiveBadges();
    }

    @Override
    public void onNotificationPosted(StatusBarNotification sbn, RankingMap rankingMap) {
        refreshActiveBadges();
    }

    @Override
    public void onNotificationRemoved(StatusBarNotification sbn) {
        if (sbn != null) {
            AstmoraOverlayService.onExternalNotificationRemoved(sbn.getKey());
        }
        refreshActiveBadges();
    }

    @Override
    public void onListenerDisconnected() {
        super.onListenerDisconnected();
        publishCounts(Collections.emptyMap());
    }

    private void refreshActiveBadges() {
        try {
            StatusBarNotification[] active = getActiveNotifications();
            if (active == null || active.length == 0) {
                publishCounts(Collections.emptyMap());
                return;
            }
            Map<String, Integer> next = new HashMap<>();
            String selfPkg = getPackageName();
            for (StatusBarNotification sbn : active) {
                if (sbn == null) continue;
                String pkg = sbn.getPackageName();
                if (TextUtils.isEmpty(pkg) || pkg.equals(selfPkg)) continue;
                Notification notif = sbn.getNotification();
                if (notif == null) continue;
                // Skip ongoing foreground-service bars & summary container shells so badges stay accurate
                if (sbn.isOngoing()) continue;
                if ((notif.flags & Notification.FLAG_GROUP_SUMMARY) != 0) continue;
                if ((notif.flags & Notification.FLAG_FOREGROUND_SERVICE) != 0) continue;
                Integer cur = next.get(pkg);
                next.put(pkg, cur == null ? 1 : cur + 1);
            }
            publishCounts(Collections.unmodifiableMap(next));
        } catch (Throwable ignored) {
        }
    }

    private static void publishCounts(Map<String, Integer> next) {
        badgeCounts = next;
        for (BadgeListener listener : badgeListeners) {
            try {
                listener.onBadgesChanged(next);
            } catch (Throwable ignored) {
            }
        }
    }
}
