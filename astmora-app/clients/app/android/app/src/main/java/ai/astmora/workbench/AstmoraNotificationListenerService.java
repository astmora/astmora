package ai.astmora.workbench;

import android.content.ComponentName;
import android.content.Context;
import android.provider.Settings;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;
import android.text.TextUtils;

/**
 * 标准 Android NotificationListenerService（保留组件声明以兼容已授权设备）。
 * 为避免打扰日常使用，已停用通知栏第三方消息接管：悬浮球不再显示来自系统通知栏的其他应用通知。
 */
public class AstmoraNotificationListenerService extends NotificationListenerService {
    private static final String PREFS = "astmora_device_overlay";
    private static final String KEY_SYSTEM_CAPSULE = "system_notif_capsule";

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
    public void onNotificationPosted(StatusBarNotification sbn) {
        // 已停用通知栏接管，不再将系统或其他应用通知推送到悬浮球。
    }

    @Override
    public void onNotificationPosted(StatusBarNotification sbn, RankingMap rankingMap) {
        // 已停用通知栏接管，不再将系统或其他应用通知推送到悬浮球。
    }

    @Override
    public void onNotificationRemoved(StatusBarNotification sbn) {
        if (sbn != null) {
            AstmoraOverlayService.onExternalNotificationRemoved(sbn.getKey());
        }
    }
}
