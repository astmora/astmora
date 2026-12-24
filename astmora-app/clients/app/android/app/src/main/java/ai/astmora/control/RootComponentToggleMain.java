package ai.astmora.control;

import android.content.ComponentName;
import android.content.pm.PackageManager;
import android.os.IBinder;
import java.lang.reflect.Method;

/**
 * Invoked via `CLASSPATH=<apk> /system/bin/app_process64 /system/bin ai.astmora.control.RootComponentToggleMain
 * <disable|enable> <pkg> <className> [userId]` as UID 0 (Root).
 *
 * Uses `IPackageManager.setComponentEnabledSetting(..., PackageManager.DONT_KILL_APP, userId, ...)`
 * so disabling an OEM stock Home Activity (e.g. `com.android.launcher/.Launcher`) does NOT kill the
 * host process (`TouchInteractionService` / `RecentsActivity`), preventing ColorOS's
 * `LauncherApplication.onCreate()` from restarting and immediately re-enabling `.Launcher`.
 */
public final class RootComponentToggleMain {
    private RootComponentToggleMain() {}

    public static void main(String[] args) {
        if (args == null || args.length < 3) {
            System.err.println("usage: <disable|enable> <pkg> <className> [userId]");
            System.exit(2);
            return;
        }
        String mode = args[0] == null ? "" : args[0].trim().toLowerCase();
        String pkg = args[1] == null ? "" : args[1].trim();
        String cls = args[2] == null ? "" : args[2].trim();
        int userId = 0;
        if (args.length >= 4) {
            try {
                userId = Integer.parseInt(args[3].trim());
            } catch (Throwable ignored) {
                userId = 0;
            }
        }
        int newState;
        if ("disable".equals(mode)) {
            newState = PackageManager.COMPONENT_ENABLED_STATE_DISABLED;
        } else if ("enable".equals(mode)) {
            newState = PackageManager.COMPONENT_ENABLED_STATE_ENABLED;
        } else {
            System.err.println("unsupported mode: " + mode);
            System.exit(2);
            return;
        }
        if (pkg.isEmpty() || cls.isEmpty()) {
            System.err.println("empty component");
            System.exit(2);
            return;
        }
        if (cls.startsWith(".")) {
            cls = pkg + cls;
        }
        try {
            Class<?> sm = Class.forName("android.os.ServiceManager");
            IBinder binder = (IBinder) sm.getMethod("getService", String.class).invoke(null, "package");
            if (binder == null) {
                System.err.println("package service binder null");
                System.exit(3);
                return;
            }
            Class<?> stub = Class.forName("android.content.pm.IPackageManager$Stub");
            Object pm = stub.getMethod("asInterface", IBinder.class).invoke(null, binder);
            ComponentName cn = new ComponentName(pkg, cls);
            boolean invoked = false;
            for (Method m : pm.getClass().getMethods()) {
                if (!"setComponentEnabledSetting".equals(m.getName())) continue;
                Class<?>[] pt = m.getParameterTypes();
                if (pt.length == 5
                        && pt[0] == ComponentName.class
                        && pt[1] == int.class
                        && pt[2] == int.class
                        && pt[3] == int.class
                        && pt[4] == String.class) {
                    m.invoke(pm, cn, newState, PackageManager.DONT_KILL_APP, userId, "com.android.shell");
                    invoked = true;
                    break;
                } else if (pt.length == 4
                        && pt[0] == ComponentName.class
                        && pt[1] == int.class
                        && pt[2] == int.class
                        && pt[3] == int.class) {
                    m.invoke(pm, cn, newState, PackageManager.DONT_KILL_APP, userId);
                    invoked = true;
                    break;
                }
            }
            if (!invoked) {
                System.err.println("setComponentEnabledSetting overload not found");
                System.exit(4);
                return;
            }
            System.out.println("OK " + mode + " " + pkg + "/" + cls);
            System.exit(0);
        } catch (Throwable t) {
            Throwable cause = t.getCause() != null ? t.getCause() : t;
            System.err.println("ERR " + cause.getClass().getSimpleName() + ": " + cause.getMessage());
            System.exit(5);
        }
    }
}
