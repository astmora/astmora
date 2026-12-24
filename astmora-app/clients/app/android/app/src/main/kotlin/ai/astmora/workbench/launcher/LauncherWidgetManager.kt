package ai.astmora.workbench.launcher

import android.app.Activity
import android.appwidget.AppWidgetHost
import android.appwidget.AppWidgetHostView
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProviderInfo
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.compose.runtime.Immutable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.Locale

@Immutable
internal data class AvailableWidgetItem(
    val provider: AppWidgetProviderInfo,
    val packageName: String,
    val appLabel: String,
    val widgetLabel: String,
    val sizeHint: String,
)

internal class LauncherWidgetManager(context: Context) {
    companion object {
        const val HOST_ID = 0xA570
        const val REQUEST_CONFIGURE_WIDGET = 0xA572

        fun suggestWidgetSize(minHeightDp: Int): LauncherWidgetSize = when {
            minHeightDp <= 110 -> LauncherWidgetSize.Compact
            minHeightDp <= 210 -> LauncherWidgetSize.Medium
            else -> LauncherWidgetSize.Tall
        }

        fun formatGridHint(minWidthDp: Int, minHeightDp: Int): String {
            val cols = ((minWidthDp + 30) / 70).coerceIn(1, 5)
            val rows = ((minHeightDp + 30) / 70).coerceIn(1, 5)
            return "${cols}×${rows}"
        }
    }

    private val appContext = context.applicationContext
    private val appWidgetManager: AppWidgetManager? = runCatching {
        AppWidgetManager.getInstance(appContext)
    }.getOrNull()
    private val appWidgetHost: AppWidgetHost = AppWidgetHost(appContext, HOST_ID)
    private var listening = false

    fun startListening() {
        if (listening) return
        runCatching {
            appWidgetHost.startListening()
            listening = true
        }
    }

    fun stopListening() {
        if (!listening) return
        runCatching {
            appWidgetHost.stopListening()
        }
        listening = false
    }

    fun allocateWidgetId(): Int = runCatching {
        appWidgetHost.allocateAppWidgetId()
    }.getOrDefault(AppWidgetManager.INVALID_APPWIDGET_ID)

    fun deleteWidgetId(appWidgetId: Int) {
        if (appWidgetId <= 0) return
        runCatching {
            appWidgetHost.deleteAppWidgetId(appWidgetId)
        }
    }

    fun bindIfAllowed(appWidgetId: Int, provider: AppWidgetProviderInfo): Boolean {
        val mgr = appWidgetManager ?: return false
        return runCatching {
            mgr.bindAppWidgetIdIfAllowed(appWidgetId, provider.profile, provider.provider, null)
        }.getOrDefault(false)
    }

    fun buildBindIntent(appWidgetId: Int, provider: AppWidgetProviderInfo): Intent =
        Intent(AppWidgetManager.ACTION_APPWIDGET_BIND).apply {
            putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, appWidgetId)
            putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER, provider.provider)
            putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER_PROFILE, provider.profile)
        }

    fun getProviderInfo(appWidgetId: Int): AppWidgetProviderInfo? = runCatching {
        appWidgetManager?.getAppWidgetInfo(appWidgetId)
    }.getOrNull()

    fun requiresConfiguration(provider: AppWidgetProviderInfo): Boolean {
        if (provider.configure == null) return false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val optional = (provider.widgetFeatures and AppWidgetProviderInfo.WIDGET_FEATURE_CONFIGURATION_OPTIONAL) != 0
            if (optional) return false
        }
        return true
    }

    fun startConfigureActivity(activity: Activity, appWidgetId: Int): Boolean = runCatching {
        appWidgetHost.startAppWidgetConfigureActivityForResult(
            activity,
            appWidgetId,
            0,
            REQUEST_CONFIGURE_WIDGET,
            null,
        )
        true
    }.getOrDefault(false)

    fun pruneMissingWidgets(context: Context): List<LauncherWidgetEntry> {
        val mgr = appWidgetManager ?: return AstmoraLauncherPreferences.read(context).widgets
        val current = AstmoraLauncherPreferences.read(context).widgets
        val valid = ArrayList<LauncherWidgetEntry>(current.size)
        var changed = false
        for (entry in current) {
            val info = runCatching { mgr.getAppWidgetInfo(entry.appWidgetId) }.getOrNull()
            if (info != null) {
                valid.add(entry)
            } else {
                deleteWidgetId(entry.appWidgetId)
                changed = true
            }
        }
        if (changed) {
            AstmoraLauncherPreferences.saveWidgets(context, valid)
        }
        return valid
    }

    fun createHostView(
        context: Context,
        appWidgetId: Int,
        widthDp: Int,
        heightDp: Int,
    ): AppWidgetHostView? {
        val info = getProviderInfo(appWidgetId) ?: return null
        return runCatching {
            val view = appWidgetHost.createView(context, appWidgetId, info)
            view.setAppWidget(appWidgetId, info)
            val options = Bundle().apply {
                putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, widthDp)
                putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH, widthDp)
                putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, heightDp)
                putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, heightDp)
            }
            view.updateAppWidgetOptions(options)
            view
        }.getOrNull()
    }

    suspend fun loadAvailableWidgets(context: Context): List<AvailableWidgetItem> = withContext(Dispatchers.IO) {
        val mgr = appWidgetManager ?: return@withContext emptyList()
        val pm = context.packageManager
        val providers = runCatching { mgr.installedProviders.orEmpty() }.getOrDefault(emptyList())
        providers.mapNotNull { info ->
            val pkg = info.provider?.packageName ?: return@mapNotNull null
            val appLabel = runCatching {
                val ai = pm.getApplicationInfo(pkg, 0)
                pm.getApplicationLabel(ai)?.toString()?.trim()
            }.getOrNull().takeUnless { it.isNullOrBlank() } ?: pkg
            val widgetLabel = runCatching {
                info.loadLabel(pm)?.trim()
            }.getOrNull().takeUnless { it.isNullOrBlank() } ?: appLabel
            AvailableWidgetItem(
                provider = info,
                packageName = pkg,
                appLabel = appLabel,
                widgetLabel = widgetLabel,
                sizeHint = formatGridHint(info.minWidth, info.minHeight),
            )
        }.sortedWith(
            compareBy<AvailableWidgetItem> { it.appLabel.lowercase(Locale.ROOT) }
                .thenBy { it.widgetLabel.lowercase(Locale.ROOT) },
        )
    }
}
