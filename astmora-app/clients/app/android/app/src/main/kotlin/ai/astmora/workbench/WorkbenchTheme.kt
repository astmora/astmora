package ai.astmora.workbench

import android.content.Context
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

enum class WorkbenchThemeMode(
    val storageValue: String,
    val label: String,
    val group: String,
    val swatchColor: Long?,
) {
    Light("light", "浅色", "primary", 0xFFFFFFFF),
    Dark("dark", "深色", "primary", 0xFF2D8B62),
    System("system", "跟随系统", "primary", null),
    Ivory("ivory", "暖纸", "variant", 0xFFF5EFE4),
    Zinc("zinc", "冷灰", "variant", 0xFF808080),
    Midnight("midnight", "午夜", "variant", 0xFF4A6BA8),
    Terracotta("terracotta", "暖陶", "variant", 0xFFD97757),
    Slate("slate", "雾蓝", "variant", 0xFF8CAAEE),
    PureBlack("pureBlack", "纯黑", "variant", 0xFF000000),
}

fun WorkbenchThemeMode.resolveIsDark(systemDark: Boolean): Boolean = when (this) {
    WorkbenchThemeMode.Light, WorkbenchThemeMode.Ivory -> false
    WorkbenchThemeMode.System -> systemDark
    else -> true
}

object WorkbenchThemeModeStore {
    private const val PREFERENCES = "astmora_workbench"
    private const val THEME_MODE = "theme_mode"

    fun read(context: Context): WorkbenchThemeMode {
        val value = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
            .getString(THEME_MODE, WorkbenchThemeMode.System.storageValue)
        return WorkbenchThemeMode.entries.firstOrNull { it.storageValue == value }
            ?: WorkbenchThemeMode.System
    }

    fun write(context: Context, mode: WorkbenchThemeMode) {
        context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
            .edit()
            .putString(THEME_MODE, mode.storageValue)
            .apply()
    }
}

@Immutable
data class WorkbenchColors(
    val background: Color,
    val foreground: Color,
    val card: Color,
    val popover: Color,
    val popoverForeground: Color,
    val menuHover: Color,
    val muted: Color,
    val mutedForeground: Color,
    val extraMuted: Color,
    val accent: Color,
    val brand: Color,
    val onBrand: Color,
    val brandBright: Color,
    val border: Color,
    val borderAccent: Color,
    val destructive: Color,
    val input: Color,
    val chat: Color,
    val codeBg: Color,
    val userBubble: Color,
    val userBubbleBorder: Color,
    val sidebarSelected: Color,
    val statusOnline: Color,
    val statusRunning: Color,
    val statusWarning: Color = Color(0xFFF59E0B),
    val surfaceElevated: Color = card,
)

@Immutable
data class WorkbenchSpacing(
    val xs: Int = 4,
    val sm: Int = 8,
    val md: Int = 12,
    val lg: Int = 16,
    val xl: Int = 24,
) {
    val xsDp: Dp get() = xs.dp
    val smDp: Dp get() = sm.dp
    val mdDp: Dp get() = md.dp
    val lgDp: Dp get() = lg.dp
    val xlDp: Dp get() = xl.dp
}

@Immutable
data class WorkbenchRadius(
    val sm: Int = 8,
    val md: Int = 12,
    val lg: Int = 16,
    val xl: Int = 22,
    val sheet: Int = 24,
    val pill: Int = 999,
) {
    val smDp: Dp get() = sm.dp
    val mdDp: Dp get() = md.dp
    val lgDp: Dp get() = lg.dp
    val xlDp: Dp get() = xl.dp
    val sheetDp: Dp get() = sheet.dp
    val pillDp: Dp get() = pill.dp
}

@Immutable
data class WorkbenchTypography(
    val pageTitle: TextStyle = TextStyle(
        fontSize = 22.sp,
        lineHeight = 28.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = (-0.25).sp,
    ),
    val barTitle: TextStyle = TextStyle(
        fontSize = 16.5.sp,
        lineHeight = 21.sp,
        fontWeight = FontWeight.SemiBold,
    ),
    val sectionTitle: TextStyle = TextStyle(
        fontSize = 12.5.sp,
        lineHeight = 16.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = 0.15.sp,
    ),
    val itemTitle: TextStyle = TextStyle(
        fontSize = 15.5.sp,
        lineHeight = 20.sp,
        fontWeight = FontWeight.Medium,
    ),
    val body: TextStyle = TextStyle(
        fontSize = 15.sp,
        lineHeight = 22.sp,
        fontWeight = FontWeight.Normal,
    ),
    val subtitle: TextStyle = TextStyle(
        fontSize = 13.sp,
        lineHeight = 18.sp,
        fontWeight = FontWeight.Normal,
    ),
    val caption: TextStyle = TextStyle(
        fontSize = 12.sp,
        lineHeight = 16.sp,
        fontWeight = FontWeight.Normal,
    ),
    val badge: TextStyle = TextStyle(
        fontSize = 10.5.sp,
        lineHeight = 13.sp,
        fontWeight = FontWeight.SemiBold,
    ),
)

val LocalWorkbenchColors = staticCompositionLocalOf { darkWorkbenchColors() }
val LocalWorkbenchSpacing = staticCompositionLocalOf { WorkbenchSpacing() }
val LocalWorkbenchRadius = staticCompositionLocalOf { WorkbenchRadius() }
val LocalWorkbenchTypography = staticCompositionLocalOf { WorkbenchTypography() }

fun lightWorkbenchColors() = WorkbenchColors(
    background = Color(0xFFF6F8FA),
    foreground = Color(0xFF1C2127),
    card = Color(0xFFFFFFFF),
    popover = Color(0xFFFFFFFF),
    popoverForeground = Color(0xFF1C2127),
    menuHover = Color(0xFFE8EDF4),
    muted = Color(0xFFEDF0F5),
    mutedForeground = Color(0xFF525B66),
    extraMuted = Color(0xFF737D8C),
    accent = Color(0xFFE5EAF1),
    brand = Color(0xFF16774E),
    onBrand = Color.White,
    brandBright = Color(0xFF19935C),
    border = Color(0xFFDFE4EC),
    borderAccent = Color(0xFFCAD2DE),
    destructive = Color(0xFFC0392B),
    input = Color(0xFFCFD7E3),
    chat = Color(0xFFFBFCFD),
    codeBg = Color(0xFFEEF2F6),
    userBubble = Color(0xFFE7F4ED),
    userBubbleBorder = Color(0xFFC7E3D4),
    sidebarSelected = Color(0xFFDFF0E7),
    statusOnline = Color(0xFF1D9A50),
    statusRunning = Color(0xFF207DE0),
    statusWarning = Color(0xFFB87003),
    surfaceElevated = Color(0xFFFFFFFF),
)

fun darkWorkbenchColors() = WorkbenchColors(
    background = Color(0xFF111414),
    foreground = Color(0xFFF2F5F4),
    card = Color(0xFF171B1B),
    popover = Color(0xFF1E2424),
    popoverForeground = Color(0xFFF4F7F6),
    menuHover = Color(0xFF283130),
    muted = Color(0xFF1C2222),
    mutedForeground = Color(0xFF96A09E),
    extraMuted = Color(0xFF687371),
    accent = Color(0xFF222929),
    brand = Color(0xFF1E8755),
    onBrand = Color.White,
    brandBright = Color(0xFF5AD497),
    border = Color(0xFF222A29),
    borderAccent = Color(0xFF2E3837),
    destructive = Color(0xFFD9534F),
    input = Color(0xFF1B2121),
    chat = Color(0xFF111414),
    codeBg = Color(0xFF161B1B),
    userBubble = Color(0xFF1B2121),
    userBubbleBorder = Color(0xFF283130),
    sidebarSelected = Color(0xFF1D2824),
    statusOnline = Color(0xFF34C769),
    statusRunning = Color(0xFF56AAF7),
    statusWarning = Color(0xFFE5A93C),
    surfaceElevated = Color(0xFF1E2424),
)

fun ivoryWorkbenchColors() = lightWorkbenchColors().copy(
    background = Color(0xFFF2EDE4),
    foreground = Color(0xFF23201B),
    card = Color(0xFFFFFDF9),
    popover = Color(0xFFFFFDF9),
    popoverForeground = Color(0xFF23201B),
    menuHover = Color(0xFFECE6DA),
    muted = Color(0xFFEFEAE0),
    mutedForeground = Color(0xFF6F675C),
    extraMuted = Color(0xFF9A9184),
    accent = Color(0xFFE8E1D4),
    brand = Color(0xFF20744A),
    brandBright = Color(0xFF1E8853),
    border = Color(0xFFE6DFD3),
    borderAccent = Color(0xFFD7CEBF),
    destructive = Color(0xFFB44338),
    input = Color(0xFFE6DFD3),
    chat = Color(0xFFFAF7F2),
    codeBg = Color(0xFFF1ECE2),
    userBubble = Color(0xFFF2EDE3),
    userBubbleBorder = Color(0xFFE4DDD0),
    sidebarSelected = Color(0xFFE3E5DD),
    surfaceElevated = Color(0xFFFFFDF9),
)

fun workbenchColorsFor(mode: WorkbenchThemeMode, systemDark: Boolean): WorkbenchColors {
    if (mode == WorkbenchThemeMode.Ivory) return ivoryWorkbenchColors()
    if (!mode.resolveIsDark(systemDark)) return lightWorkbenchColors()
    val base = darkWorkbenchColors()
    return when (mode) {
        WorkbenchThemeMode.Zinc -> base.copy(
            background = Color(0xFF18181B),
            chat = Color(0xFF18181B),
            card = Color(0xFF1F1F22),
            popover = Color(0xFF27272A),
            muted = Color(0xFF27272A),
            codeBg = Color(0xFF27272A),
            accent = Color(0xFF27272A),
            input = Color(0xFF27272A),
            sidebarSelected = Color(0xFF27272A),
            userBubble = Color(0xFF212125),
            userBubbleBorder = Color(0xFF2C2C31),
            mutedForeground = Color(0xFFA1A1AA),
            extraMuted = Color(0xFF71717A),
            border = Color(0xFF27272A),
            borderAccent = Color(0xFF303036),
            brand = Color(0xFFE4E4E7),
            onBrand = Color(0xFF18181B),
            brandBright = Color(0xFFFAFAFA),
            destructive = Color(0xFFC44A4A),
            menuHover = Color(0xFF303036),
            surfaceElevated = Color(0xFF27272B),
        )
        WorkbenchThemeMode.Midnight -> base.copy(
            background = Color(0xFF161820),
            chat = Color(0xFF161820),
            card = Color(0xFF1C1E27),
            popover = Color(0xFF252731),
            muted = Color(0xFF252731),
            codeBg = Color(0xFF252731),
            accent = Color(0xFF252731),
            input = Color(0xFF252731),
            sidebarSelected = Color(0xFF252731),
            userBubble = Color(0xFF1F212B),
            userBubbleBorder = Color(0xFF2A2D3C),
            mutedForeground = Color(0xFF9A9DB0),
            extraMuted = Color(0xFF6B6E82),
            border = Color(0xFF242636),
            borderAccent = Color(0xFF2E3040),
            brand = Color(0xFF3B6FCF),
            brandBright = Color(0xFF7EAAEB),
            destructive = Color(0xFFC44A52),
            menuHover = Color(0xFF2E3040),
            surfaceElevated = Color(0xFF262936),
        )
        WorkbenchThemeMode.Terracotta -> base.copy(
            background = Color(0xFF1F1F1E),
            chat = Color(0xFF1F1F1E),
            card = Color(0xFF262523),
            popover = Color(0xFF2F2D2B),
            muted = Color(0xFF2F2D2B),
            codeBg = Color(0xFF2F2D2B),
            accent = Color(0xFF2F2D2B),
            input = Color(0xFF2F2D2B),
            sidebarSelected = Color(0xFF2F2D2B),
            userBubble = Color(0xFF282725),
            userBubbleBorder = Color(0xFF34322E),
            mutedForeground = Color(0xFFADA9A5),
            extraMuted = Color(0xFF78746F),
            border = Color(0xFF2C2A27),
            borderAccent = Color(0xFF36332F),
            brand = Color(0xFFD97757),
            brandBright = Color(0xFFE89A7F),
            destructive = Color(0xFFCF513E),
            menuHover = Color(0xFF36332F),
            surfaceElevated = Color(0xFF302E2B),
        )
        WorkbenchThemeMode.Slate -> base.copy(
            background = Color(0xFF282C34),
            chat = Color(0xFF282C34),
            card = Color(0xFF2F333D),
            popover = Color(0xFF383C48),
            muted = Color(0xFF383C48),
            codeBg = Color(0xFF383C48),
            accent = Color(0xFF383C48),
            input = Color(0xFF383C48),
            sidebarSelected = Color(0xFF383C48),
            userBubble = Color(0xFF313640),
            userBubbleBorder = Color(0xFF3C4250),
            mutedForeground = Color(0xFFC8CCD8),
            extraMuted = Color(0xFFA0A4B2),
            border = Color(0xFF353A47),
            borderAccent = Color(0xFF3F4454),
            brand = Color(0xFF89B4FA),
            onBrand = Color(0xFF181B22),
            brandBright = Color(0xFFB4D0FC),
            destructive = Color(0xFFC44A55),
            menuHover = Color(0xFF3F4454),
            surfaceElevated = Color(0xFF373B47),
        )
        WorkbenchThemeMode.PureBlack -> base.copy(
            background = Color(0xFF000000),
            chat = Color(0xFF000000),
            card = Color(0xFF0A0A0A),
            popover = Color(0xFF111111),
            muted = Color(0xFF111111),
            codeBg = Color(0xFF111111),
            accent = Color(0xFF111111),
            input = Color(0xFF111111),
            sidebarSelected = Color(0xFF111111),
            userBubble = Color(0xFF0E0E0E),
            userBubbleBorder = Color(0xFF1F1F1F),
            mutedForeground = Color(0xFFA1A1AA),
            extraMuted = Color(0xFF71717A),
            border = Color(0xFF1C1C1C),
            borderAccent = Color(0xFF242424),
            brand = Color(0xFF20744A),
            brandBright = Color(0xFF7CCBA0),
            destructive = Color(0xFFC44A4A),
            menuHover = Color(0xFF1C1C1C),
            surfaceElevated = Color(0xFF141414),
        )
        else -> base
    }
}

@Composable
private fun animateWorkbenchColors(target: WorkbenchColors): WorkbenchColors {
    val spec = tween<Color>(durationMillis = 220)
    return WorkbenchColors(
        background = animateColorAsState(target.background, spec, label = "theme-bg").value,
        foreground = animateColorAsState(target.foreground, spec, label = "theme-fg").value,
        card = animateColorAsState(target.card, spec, label = "theme-card").value,
        popover = animateColorAsState(target.popover, spec, label = "theme-popover").value,
        popoverForeground = animateColorAsState(target.popoverForeground, spec, label = "theme-popover-fg").value,
        menuHover = animateColorAsState(target.menuHover, spec, label = "theme-menu-hover").value,
        muted = animateColorAsState(target.muted, spec, label = "theme-muted").value,
        mutedForeground = animateColorAsState(target.mutedForeground, spec, label = "theme-muted-fg").value,
        extraMuted = animateColorAsState(target.extraMuted, spec, label = "theme-extra-muted").value,
        accent = animateColorAsState(target.accent, spec, label = "theme-accent").value,
        brand = animateColorAsState(target.brand, spec, label = "theme-brand").value,
        onBrand = animateColorAsState(target.onBrand, spec, label = "theme-on-brand").value,
        brandBright = animateColorAsState(target.brandBright, spec, label = "theme-brand-bright").value,
        border = animateColorAsState(target.border, spec, label = "theme-border").value,
        borderAccent = animateColorAsState(target.borderAccent, spec, label = "theme-border-accent").value,
        destructive = animateColorAsState(target.destructive, spec, label = "theme-destructive").value,
        input = animateColorAsState(target.input, spec, label = "theme-input").value,
        chat = animateColorAsState(target.chat, spec, label = "theme-chat").value,
        codeBg = animateColorAsState(target.codeBg, spec, label = "theme-code-bg").value,
        userBubble = animateColorAsState(target.userBubble, spec, label = "theme-user-bubble").value,
        userBubbleBorder = animateColorAsState(target.userBubbleBorder, spec, label = "theme-user-bubble-border").value,
        sidebarSelected = animateColorAsState(target.sidebarSelected, spec, label = "theme-sidebar-sel").value,
        statusOnline = animateColorAsState(target.statusOnline, spec, label = "theme-online").value,
        statusRunning = animateColorAsState(target.statusRunning, spec, label = "theme-running").value,
        statusWarning = animateColorAsState(target.statusWarning, spec, label = "theme-warning").value,
        surfaceElevated = animateColorAsState(target.surfaceElevated, spec, label = "theme-elevated").value,
    )
}

@Composable
fun WorkbenchTheme(
    mode: WorkbenchThemeMode = WorkbenchThemeMode.System,
    content: @Composable () -> Unit,
) {
    val systemDark = isSystemInDarkTheme()
    val darkTheme = mode.resolveIsDark(systemDark)
    val colors = animateWorkbenchColors(workbenchColorsFor(mode, systemDark))
    val scheme = if (darkTheme) {
        darkColorScheme(
            primary = colors.brand,
            onPrimary = colors.onBrand,
            background = colors.background,
            onBackground = colors.foreground,
            surface = colors.popover,
            onSurface = colors.popoverForeground,
            surfaceVariant = colors.menuHover,
            onSurfaceVariant = colors.mutedForeground,
            surfaceContainer = colors.popover,
            surfaceContainerHigh = colors.menuHover,
            outline = colors.border,
            error = colors.destructive,
        )
    } else {
        lightColorScheme(
            primary = colors.brand,
            onPrimary = colors.onBrand,
            background = colors.background,
            onBackground = colors.foreground,
            surface = colors.popover,
            onSurface = colors.popoverForeground,
            surfaceVariant = colors.menuHover,
            onSurfaceVariant = colors.mutedForeground,
            surfaceContainer = colors.popover,
            surfaceContainerHigh = colors.menuHover,
            outline = colors.border,
            error = colors.destructive,
        )
    }
    CompositionLocalProvider(
        LocalWorkbenchColors provides colors,
        LocalWorkbenchSpacing provides WorkbenchSpacing(),
        LocalWorkbenchRadius provides WorkbenchRadius(),
        LocalWorkbenchTypography provides WorkbenchTypography(),
    ) {
        MaterialTheme(colorScheme = scheme, content = content)
    }
}
