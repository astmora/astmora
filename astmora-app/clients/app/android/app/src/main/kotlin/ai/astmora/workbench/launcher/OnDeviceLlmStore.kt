package ai.astmora.workbench.launcher

import android.content.Context

internal data class OnDeviceLlmPreset(
    val id: String,
    val label: String,
    val baseUrl: String,
    val model: String,
    val vision: Boolean,
)

internal data class OnDeviceLlmConfig(
    val baseUrl: String = "",
    val apiKey: String = "",
    val model: String = "",
    val visionEnabled: Boolean = false,
    val preferVirtualScreen: Boolean = true,
) {
    val configured: Boolean
        get() = baseUrl.trim().startsWith("http") && apiKey.trim().isNotEmpty() && model.trim().isNotEmpty()
}

internal object OnDeviceLlmStore {
    private const val PREFS_NAME = "astmora_ondevice_agent"
    private const val KEY_BASE_URL = "base_url"
    private const val KEY_API_KEY = "api_key"
    private const val KEY_MODEL = "model"
    private const val KEY_VISION = "vision_enabled"
    private const val KEY_PREFER_VIRTUAL = "prefer_virtual_screen"

    val PRESETS: List<OnDeviceLlmPreset> = listOf(
        OnDeviceLlmPreset(
            id = "deepseek",
            label = "DeepSeek 极速",
            baseUrl = "https://api.deepseek.com/v1",
            model = "deepseek-chat",
            vision = false,
        ),
        OnDeviceLlmPreset(
            id = "ark-fast",
            label = "方舟极速",
            baseUrl = "https://ark.cn-beijing.volces.com/api/v3",
            model = "doubao-1-5-lite-32k-250115",
            vision = false,
        ),
        OnDeviceLlmPreset(
            id = "ark-vl",
            label = "方舟视觉",
            baseUrl = "https://ark.cn-beijing.volces.com/api/v3",
            model = "doubao-1-5-vision-lite-250315",
            vision = true,
        ),
        OnDeviceLlmPreset(
            id = "qwen-fast",
            label = "千问极速",
            baseUrl = "https://dashscope.aliyuncs.com/compatible-mode/v1",
            model = "qwen-turbo",
            vision = false,
        ),
        OnDeviceLlmPreset(
            id = "openai",
            label = "OpenAI",
            baseUrl = "https://api.openai.com/v1",
            model = "gpt-4o-mini",
            vision = false,
        ),
    )

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun read(context: Context): OnDeviceLlmConfig {
        val sp = prefs(context)
        return OnDeviceLlmConfig(
            baseUrl = sp.getString(KEY_BASE_URL, "").orEmpty().trim(),
            apiKey = sp.getString(KEY_API_KEY, "").orEmpty().trim(),
            model = sp.getString(KEY_MODEL, "").orEmpty().trim(),
            visionEnabled = sp.getBoolean(KEY_VISION, false),
            preferVirtualScreen = sp.getBoolean(KEY_PREFER_VIRTUAL, true),
        )
    }

    fun write(context: Context, config: OnDeviceLlmConfig) {
        prefs(context).edit()
            .putString(KEY_BASE_URL, config.baseUrl.trim().trimEnd('/'))
            .putString(KEY_API_KEY, config.apiKey.trim())
            .putString(KEY_MODEL, config.model.trim())
            .putBoolean(KEY_VISION, config.visionEnabled)
            .putBoolean(KEY_PREFER_VIRTUAL, config.preferVirtualScreen)
            .apply()
    }
}
