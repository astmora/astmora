package ai.astmora.workbench.launcher

import android.content.pm.PackageManager
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AstmoraLauncherLogicTest {
    private val sampleApps = listOf(
        LauncherAppEntry("com.tencent.mm", ".ui.LauncherUI", "WeChat"),
        LauncherAppEntry("com.android.settings", ".Settings", "Settings"),
        LauncherAppEntry("com.android.camera", ".Camera", "Camera"),
        LauncherAppEntry("com.android.chrome", ".Main", "Chrome"),
        LauncherAppEntry("com.android.dialer", ".Dialtacts", "Phone"),
        LauncherAppEntry("ai.astmora", "ai.astmora.workbench.MainActivity", "Astmora", isSelf = true),
        LauncherAppEntry("tv.danmaku.bili", ".Main", "Bilibili"),
        LauncherAppEntry("com.eg.android.AlipayGphone", ".AlipayLogin", "支付宝"),
        LauncherAppEntry("com.example.calc", ".Calc", "科学计算器"),
        LauncherAppEntry("com.example.notes", ".Notes", "日常便签"),
    )

    @Test
    fun resolvesLauncherHomeStatesCorrectly() {
        assertEquals(
            LauncherHomeState.Disabled,
            AstmoraLauncherController.resolveLauncherHomeState(
                aliasEnabled = false,
                currentDefaultHomePackage = "ai.astmora",
                selfPackage = "ai.astmora",
            ),
        )
        assertEquals(
            LauncherHomeState.EnabledNotDefault,
            AstmoraLauncherController.resolveLauncherHomeState(
                aliasEnabled = true,
                currentDefaultHomePackage = "com.android.launcher3",
                selfPackage = "ai.astmora",
            ),
        )
        assertEquals(
            LauncherHomeState.ActiveDefault,
            AstmoraLauncherController.resolveLauncherHomeState(
                aliasEnabled = true,
                currentDefaultHomePackage = "ai.astmora",
                selfPackage = "ai.astmora",
            ),
        )
        assertTrue(AstmoraLauncherController.isComponentSettingEnabled(PackageManager.COMPONENT_ENABLED_STATE_DEFAULT))
        assertTrue(AstmoraLauncherController.isComponentSettingEnabled(PackageManager.COMPONENT_ENABLED_STATE_ENABLED))
        assertFalse(AstmoraLauncherController.isComponentSettingEnabled(PackageManager.COMPONENT_ENABLED_STATE_DISABLED))

        // On ColorOS, RoleManager.isRoleHeld(ROLE_HOME) can stay true even when the OS silently
        // redirects MAIN+HOME resolution back to com.android.launcher; resolved activity must win.
        assertEquals(
            "com.android.launcher",
            AstmoraLauncherController.resolveEffectiveDefaultHomePackage(
                resolvedHomePackage = "com.android.launcher",
                roleHomeHeld = true,
                selfPackage = "ai.astmora",
            ),
        )
        assertEquals(
            "ai.astmora",
            AstmoraLauncherController.resolveEffectiveDefaultHomePackage(
                resolvedHomePackage = "android",
                roleHomeHeld = true,
                selfPackage = "ai.astmora",
            ),
        )
        assertEquals(
            "ai.astmora",
            AstmoraLauncherController.resolveEffectiveDefaultHomePackage(
                resolvedHomePackage = "ai.astmora",
                roleHomeHeld = false,
                selfPackage = "ai.astmora",
            ),
        )

        // ColorOS / HyperOS stock launcher bounce-back guard: ONLY match stock Home activities,
        // NEVER touch Recents/Quickstep/Overview/Settings or normal apps.
        assertTrue(
            AstmoraLauncherController.shouldRedirectOemStockLauncher(
                "com.android.launcher",
                "com.android.launcher.Launcher",
            ),
        )
        assertTrue(
            AstmoraLauncherController.shouldRedirectOemStockLauncher(
                "com.miui.home",
                "com.miui.home.launcher.Launcher",
            ),
        )
        assertFalse(
            AstmoraLauncherController.shouldRedirectOemStockLauncher(
                "com.android.launcher",
                "com.android.quickstep.RecentsActivity",
            ),
        )
        assertFalse(
            AstmoraLauncherController.shouldRedirectOemStockLauncher(
                "com.android.launcher",
                "com.android.launcher.settings.LauncherSettingsActivity",
            ),
        )
        assertFalse(
            AstmoraLauncherController.shouldRedirectOemStockLauncher(
                "com.tencent.mm",
                "com.tencent.mm.ui.LauncherUI",
            ),
        )
    }

    @Test
    fun extractsChinesePinyinInitialsForAnyChineseAppName() {
        assertEquals("wx", ChinesePinyinIndex.initialsOf("微信"))
        assertEquals("zfb", ChinesePinyinIndex.initialsOf("支付宝"))
        assertEquals("xhs", ChinesePinyinIndex.initialsOf("小红书"))
        assertEquals("gddt", ChinesePinyinIndex.initialsOf("高德地图"))
        assertEquals("kxjsq", ChinesePinyinIndex.initialsOf("科学计算器"))
        assertEquals("rcbq", ChinesePinyinIndex.initialsOf("日常便签"))
        assertEquals("blbl", ChinesePinyinIndex.initialsOf("哔哩哔哩"))
        assertEquals("W", ChinesePinyinIndex.sectionLetter("微信"))
        assertEquals("A", ChinesePinyinIndex.sectionLetter("Astmora"))
    }

    @Test
    fun filtersAppsByChineseAliasesPinyinPackageNameAndHiddenExclusion() {
        assertEquals(listOf("com.tencent.mm"), LauncherAppRepository.filterApps(sampleApps, "微信").map { it.packageName })
        assertEquals(listOf("com.tencent.mm"), LauncherAppRepository.filterApps(sampleApps, "wx").map { it.packageName })
        assertEquals(listOf("com.android.settings"), LauncherAppRepository.filterApps(sampleApps, "设置").map { it.packageName })
        assertEquals(listOf("ai.astmora"), LauncherAppRepository.filterApps(sampleApps, "智能中枢").map { it.packageName })
        assertEquals(listOf("ai.astmora"), LauncherAppRepository.filterApps(sampleApps, "hub").map { it.packageName })
        assertEquals(listOf("tv.danmaku.bili"), LauncherAppRepository.filterApps(sampleApps, "b站").map { it.packageName })
        assertEquals(listOf("com.example.calc"), LauncherAppRepository.filterApps(sampleApps, "jsq").map { it.packageName })
        assertEquals(listOf("com.example.notes"), LauncherAppRepository.filterApps(sampleApps, "rcbq").map { it.packageName })
        assertEquals(sampleApps.size, LauncherAppRepository.filterApps(sampleApps, "   ").size)

        val withoutHidden = LauncherAppRepository.filterApps(
            apps = sampleApps,
            query = "",
            hiddenPackages = setOf("com.example.calc", "tv.danmaku.bili"),
        )
        assertEquals(sampleApps.size - 2, withoutHidden.size)
        assertFalse(withoutHidden.any { it.packageName == "com.example.calc" })
    }

    @Test
    fun resolvesDockAppsWithPinnedPriorityAndDedupe() {
        val dock = LauncherAppRepository.resolveDockApps(
            apps = sampleApps,
            pinnedPackages = listOf("tv.danmaku.bili", "com.tencent.mm", "tv.danmaku.bili"),
            selfPackage = "ai.astmora",
            maxCount = 5,
        )
        assertEquals(5, dock.size)
        assertEquals("tv.danmaku.bili", dock[0].packageName)
        assertEquals("com.tencent.mm", dock[1].packageName)
        assertEquals(5, dock.map { it.packageName }.toSet().size)
    }

    @Test
    fun resolvesHomeGridAppsForInitialSeedAndCustomizedOrder() {
        val dockPkgs = setOf("com.android.dialer", "com.tencent.mm", "com.android.chrome", "com.android.camera", "ai.astmora")
        val seeded = LauncherAppRepository.resolveHomeGridApps(
            apps = sampleApps,
            savedHomePackages = emptyList(),
            dockPackages = dockPkgs,
            hiddenPackages = setOf("com.example.notes"),
            initialized = false,
            defaultSeedLimit = 4,
        )
        assertEquals(4, seeded.size)
        assertTrue(seeded.none { dockPkgs.contains(it.packageName) })
        assertTrue(seeded.none { it.packageName == "com.example.notes" })
        assertEquals("com.android.settings", seeded[0].packageName)
        assertEquals("com.eg.android.AlipayGphone", seeded[1].packageName)

        val custom = LauncherAppRepository.resolveHomeGridApps(
            apps = sampleApps,
            savedHomePackages = listOf("tv.danmaku.bili", "com.missing.app", "com.example.calc", "tv.danmaku.bili"),
            dockPackages = dockPkgs,
            hiddenPackages = emptySet(),
            initialized = true,
        )
        assertEquals(listOf("tv.danmaku.bili", "com.example.calc"), custom.map { it.packageName })
    }

    @Test
    fun sortsPinnedThenRecentThenAlphabetical() {
        val sorted = LauncherAppRepository.sortAppsWithRecents(
            apps = sampleApps,
            recentPackages = listOf("com.android.settings", "com.android.camera"),
            pinnedPackages = listOf("tv.danmaku.bili"),
        )
        assertEquals("tv.danmaku.bili", sorted[0].packageName)
        assertEquals("com.android.settings", sorted[1].packageName)
        assertEquals("com.android.camera", sorted[2].packageName)
    }

    @Test
    fun serializesWidgetsReordersPackagesAndComputesWidgetHints() {
        val serialized = AstmoraLauncherPreferences.serializeWidgets(
            listOf(
                LauncherWidgetEntry(101, LauncherWidgetSize.Compact),
                LauncherWidgetEntry(202, LauncherWidgetSize.Tall),
                LauncherWidgetEntry(101, LauncherWidgetSize.Medium),
                LauncherWidgetEntry(-1, LauncherWidgetSize.Medium),
            ),
        )
        val parsed = AstmoraLauncherPreferences.parseWidgets(serialized)
        assertEquals(
            listOf(
                LauncherWidgetEntry(101, LauncherWidgetSize.Compact),
                LauncherWidgetEntry(202, LauncherWidgetSize.Tall),
            ),
            parsed,
        )

        val reordered = AstmoraLauncherPreferences.reorderPackage(listOf("a", "b", "c"), "b", -1)
        assertEquals(listOf("b", "a", "c"), reordered)
        assertEquals(listOf("b", "a", "c"), AstmoraLauncherPreferences.reorderPackage(reordered, "b", -1))

        assertEquals(LauncherWidgetSize.Compact, LauncherWidgetManager.suggestWidgetSize(80))
        assertEquals(LauncherWidgetSize.Medium, LauncherWidgetManager.suggestWidgetSize(180))
        assertEquals(LauncherWidgetSize.Tall, LauncherWidgetManager.suggestWidgetSize(280))
        assertEquals("4×2", LauncherWidgetManager.formatGridHint(250, 110))
        assertEquals(LauncherBackdropStyle.Translucent, LauncherBackdropStyle.fromKey("translucent"))
        assertEquals(LauncherBackdropStyle.Balanced, LauncherBackdropStyle.fromKey("unknown"))
    }

    @Test
    fun routesOfflineBareAppAndSystemCommandsLocallyWithoutHijackingAiPrompts() {
        val openWechat = LauncherLocalCommandRouter.parseLocalAction("打开微信", sampleApps)
        assertTrue(openWechat is LocalLauncherAction.OpenApp && openWechat.app.packageName == "com.tencent.mm")

        val openCalc = LauncherLocalCommandRouter.parseLocalAction("打开 jsq", sampleApps)
        assertTrue(openCalc is LocalLauncherAction.OpenApp && openCalc.app.packageName == "com.example.calc")

        val exactAlias = LauncherLocalCommandRouter.parseLocalAction("支付宝", sampleApps)
        assertTrue(exactAlias is LocalLauncherAction.OpenApp && exactAlias.app.packageName == "com.eg.android.AlipayGphone")

        val lock = LauncherLocalCommandRouter.parseLocalAction("锁屏", sampleApps)
        assertEquals(LocalLauncherAction.SystemAction("lock", "锁屏"), lock)

        val notif = LauncherLocalCommandRouter.parseLocalAction("下拉通知栏", sampleApps)
        assertEquals(LocalLauncherAction.SystemAction("notifications", "展开通知栏"), notif)

        // Multi-step AI prompt MUST NOT be hijacked locally
        assertEquals(
            null,
            LauncherLocalCommandRouter.parseLocalAction("打开百度搜索今天北京天气并总结", sampleApps),
        )
        assertEquals(
            null,
            LauncherLocalCommandRouter.parseLocalAction("打开高德地图导航去机场", sampleApps),
        )
        assertEquals(
            null,
            LauncherLocalCommandRouter.parseLocalAction("打开美团点一杯拿铁", sampleApps),
        )
    }

    @Test
    fun parsesOnDeviceAtomicPhoneControlCommands() {
        assertEquals(
            LocalLauncherAction.SetTorch(true),
            LauncherLocalCommandRouter.parseLocalAction("打开手电筒", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetTorch(false),
            LauncherLocalCommandRouter.parseLocalAction("关闭手电筒", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetAlarm(8, 0, "Astmora 闹钟"),
            LauncherLocalCommandRouter.parseLocalAction("定明早8点闹钟", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetAlarm(21, 30, "Astmora 闹钟"),
            LauncherLocalCommandRouter.parseLocalAction("设今晚9点30分闹钟", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetTimer(300, "倒计时5分钟"),
            LauncherLocalCommandRouter.parseLocalAction("倒计时5分钟", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetTimer(3600, "1小时后提醒我"),
            LauncherLocalCommandRouter.parseLocalAction("1小时后提醒我", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetVolume(40),
            LauncherLocalCommandRouter.parseLocalAction("音量调到40%", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetVolume(0),
            LauncherLocalCommandRouter.parseLocalAction("静音", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemAction("volume_down", "调小音量"),
            LauncherLocalCommandRouter.parseLocalAction("调小音量", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SetBrightness(80),
            LauncherLocalCommandRouter.parseLocalAction("亮度调到80%", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.OpenUrl("https://dl.astmora.ai"),
            LauncherLocalCommandRouter.parseLocalAction("https://dl.astmora.ai", sampleApps),
        )
    }

    @Test
    fun parsesOnDevicePhoneAgentDecisionsSafetyAndScreenCoords() {
        assertEquals(
            "https://api.deepseek.com/v1/chat/completions",
            OnDevicePhoneAgent.buildChatCompletionsUrl("https://api.deepseek.com/v1/"),
        )
        assertEquals(
            "https://ark.cn-beijing.volces.com/api/v3/chat/completions",
            OnDevicePhoneAgent.buildChatCompletionsUrl("https://ark.cn-beijing.volces.com/api/v3/chat/completions"),
        )

        assertTrue(OnDevicePhoneAgent.isSensitiveAction("点击确认支付 38 元"))
        assertTrue(OnDevicePhoneAgent.isSensitiveAction("点击发送消息给张三"))
        assertFalse(OnDevicePhoneAgent.isSensitiveAction("点击搜索框查找附近咖啡店"))

        val tap = OnDevicePhoneAgent.parseAgentDecision(
            """
            ```json
            {"action":"tap","x":540,"y":1220,"reason":"点击搜索框"}
            ```
            """.trimIndent(),
        )
        assertEquals(PhoneAgentDecision.Tap(540, 1220, "点击搜索框"), tap)

        val typed = OnDevicePhoneAgent.parseAgentDecision(
            """{"action":"type","text":"瑞幸咖啡","clear":true,"submit":true,"reason":"输入并搜索"}""",
        )
        assertEquals(PhoneAgentDecision.TypeText("瑞幸咖啡", clear = true, submit = true, reason = "输入并搜索"), typed)

        val confirm = OnDevicePhoneAgent.parseAgentDecision(
            """{"action":"confirm","summary":"即将向张三发送微信消息"}""",
        )
        assertEquals(PhoneAgentDecision.Confirm("即将向张三发送微信消息"), confirm)

        val done = OnDevicePhoneAgent.parseAgentDecision(
            """{"action":"done","reply":"已为你找到最近 3 家咖啡店"}""",
        )
        assertEquals(PhoneAgentDecision.Done("已为你找到最近 3 家咖啡店"), done)

        val fallback = OnDevicePhoneAgent.parseAgentDecision("已处理完成")
        assertEquals(PhoneAgentDecision.Done("已处理完成"), fallback)

        // Regression test: ControlAccessibilityEngine & ControlOcrHelper emit nested center {x, y},
        // compact token-saving encoding, and OCR deduplication against Accessibility targets.
        val formatted = OnDevicePhoneAgent.formatScreenContextFromJsonString(
            screenJson = """
            {
              "screenWidth": 1080,
              "screenHeight": 2400,
              "foregroundPackage": "com.autonavi.minimap",
              "targets": [
                {"text":"搜索地点","center":{"x":512,"y":240},"clickable":true,"editable":true}
              ],
              "lines": [
                {"text":"搜索地点","center":{"x":512,"y":240},"clickable":true},
                {"text":"附近咖啡","center":{"x":300,"y":680},"clickable":true}
              ]
            }
            """.trimIndent(),
            installedApps = sampleApps,
        )
        assertTrue(formatted.contains("搜索地点@512,240[点,输]"))
        assertTrue(formatted.contains("附近咖啡@300,680"))
        assertEquals(1, formatted.split("搜索地点").size - 1) // deduplicated from OCR

        val sysToggle = OnDevicePhoneAgent.parseAgentDecision(
            """{"action":"system_toggle","key":"dnd","enabled":true,"reason":"打开勿扰模式"}""",
        )
        assertEquals(
            PhoneAgentDecision.SystemToggle(RootSystemToggle.Dnd, true, "打开勿扰模式"),
            sysToggle,
        )

        val showVirtual = OnDevicePhoneAgent.parseAgentDecision(
            """{"action":"show_virtual","reason":"把高德地图切到前台"}""",
        )
        assertEquals(PhoneAgentDecision.ShowVirtual("把高德地图切到前台"), showVirtual)

        // Multi-step micro-batching in ONE LLM response (capped at 4)
        val batch = OnDevicePhoneAgent.parseAgentPlan(
            """
            {
              "steps": [
                {"action":"tap","x":512,"y":240,"reason":"点搜索框"},
                {"action":"type","text":"瑞幸咖啡","clear":false,"submit":true,"reason":"输入并搜索"},
                {"action":"wait","ms":500,"reason":"等结果"},
                {"action":"tap","x":300,"y":800,"reason":"点第一家"},
                {"action":"tap","x":400,"y":900,"reason":"超出上限应截断"}
              ]
            }
            """.trimIndent(),
        )
        assertEquals(4, batch.size)
        assertEquals(PhoneAgentDecision.Tap(512, 240, "点搜索框"), batch[0])
        assertEquals(PhoneAgentDecision.TypeText("瑞幸咖啡", clear = false, submit = true, reason = "输入并搜索"), batch[1])

        // Step-0 pre-launch app detection
        assertEquals(
            "com.tencent.mm",
            OnDevicePhoneAgent.extractInitialAppFromGoal("打开微信给张三发个消息", sampleApps)?.packageName,
        )
        assertEquals(
            "com.eg.android.AlipayGphone",
            OnDevicePhoneAgent.extractInitialAppFromGoal("在支付宝里查看今天的账单", sampleApps)?.packageName,
        )
        assertEquals(
            "tv.danmaku.bili",
            OnDevicePhoneAgent.extractInitialAppFromGoal("去B站搜科技评测视频", sampleApps)?.packageName,
        )
        assertEquals(
            null,
            OnDevicePhoneAgent.extractInitialAppFromGoal("帮我查一下今天的天气", sampleApps),
        )
        assertEquals(
            null,
            OnDevicePhoneAgent.extractInitialAppFromGoal("打开Astmora设置", sampleApps),
        )
    }

    @Test
    fun parsesRootSystemTogglesForceStopAndProvisionScriptsSafely() {
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.Wifi, false),
            LauncherLocalCommandRouter.parseLocalAction("关闭WiFi", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.MobileData, true),
            LauncherLocalCommandRouter.parseLocalAction("打开5G流量", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.Bluetooth, false),
            LauncherLocalCommandRouter.parseLocalAction("关蓝牙", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.Airplane, true),
            LauncherLocalCommandRouter.parseLocalAction("打开飞行模式", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.Dnd, true),
            LauncherLocalCommandRouter.parseLocalAction("打开勿扰模式", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.DarkMode, true),
            LauncherLocalCommandRouter.parseLocalAction("打开深色模式", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.DarkMode, false),
            LauncherLocalCommandRouter.parseLocalAction("切换浅色模式", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.BatterySaver, true),
            LauncherLocalCommandRouter.parseLocalAction("开启省电模式", sampleApps),
        )
        assertEquals(
            LocalLauncherAction.SystemToggle(RootSystemToggle.AutoRotate, false),
            LauncherLocalCommandRouter.parseLocalAction("锁定竖屏", sampleApps),
        )

        val stopWechat = LauncherLocalCommandRouter.parseLocalAction("强停微信后台", sampleApps)
        assertTrue(stopWechat is LocalLauncherAction.ForceStopApp && stopWechat.app.packageName == "com.tencent.mm")

        // Must never force-stop Astmora itself
        assertEquals(null, LauncherLocalCommandRouter.parseLocalAction("强停Astmora", sampleApps))
        assertEquals(null, LauncherLocalCommandRouter.parseLocalAction("强停智能中枢", sampleApps))
        assertEquals(null, RootSystemBridge.buildForceStopCommand("ai.astmora", "ai.astmora"))
        assertEquals(null, RootSystemBridge.buildForceStopCommand("com.bad;rm -rf /", "ai.astmora"))
        assertEquals("am force-stop com.tencent.mm", RootSystemBridge.buildForceStopCommand("com.tencent.mm", "ai.astmora"))

        // Non-destructive Accessibility merge
        assertEquals(
            RootSystemBridge.ACCESSIBILITY_COMPONENT,
            RootSystemBridge.mergeEnabledAccessibilityServices("null"),
        )
        assertEquals(
            "com.other/.Svc:${RootSystemBridge.ACCESSIBILITY_COMPONENT}",
            RootSystemBridge.mergeEnabledAccessibilityServices("com.other/.Svc"),
        )
        assertEquals(
            "com.other/.Svc:${RootSystemBridge.ACCESSIBILITY_COMPONENT}",
            RootSystemBridge.mergeEnabledAccessibilityServices("com.other/.Svc:${RootSystemBridge.ACCESSIBILITY_COMPONENT}"),
        )

        assertEquals(
            "com.other/.Svc",
            RootSystemBridge.removeAccessibilityService("com.other/.Svc:${RootSystemBridge.ACCESSIBILITY_COMPONENT}"),
        )

        val provision = RootSystemBridge.buildProvisionScript(
            packageName = "ai.astmora",
            homeActivityClass = AstmoraLauncherController.HOME_ACTIVITY_CLASS,
            accessibilityComponent = RootSystemBridge.ACCESSIBILITY_COMPONENT,
            mergedAccessibilityServices = "com.other/.Svc:${RootSystemBridge.ACCESSIBILITY_COMPONENT}",
            pinDefaultHome = true,
            rebindAccessibilityWithoutSelf = "com.other/.Svc",
            apkPath = "/data/app/ai.astmora/base.apk",
        )
        assertTrue(provision.contains("settings put secure enabled_accessibility_services 'com.other/.Svc'"))
        assertTrue(provision.contains("sleep 0.25"))
        assertTrue(provision.contains("enabled_accessibility_services 'com.other/.Svc:${RootSystemBridge.ACCESSIBILITY_COMPONENT}'"))
        assertTrue(provision.contains("SYSTEM_ALERT_WINDOW allow"))
        assertTrue(provision.contains("WRITE_SETTINGS allow"))
        assertTrue(provision.contains("deviceidle whitelist +ai.astmora"))
        assertTrue(provision.contains("set-home-activity --user 0 ai.astmora/ai.astmora.workbench.launcher.AstmoraHomeActivity"))
        assertTrue(provision.contains("RootComponentToggleMain disable com.android.launcher com.android.launcher.Launcher 0"))
        assertFalse(provision.contains("pm disable com.android.launcher\n"))

        val restoreStock = RootSystemBridge.buildStockHomeToggleScript(enableStock = true)
        assertTrue(restoreStock.contains("pm enable com.android.launcher/.Launcher"))
        assertTrue(restoreStock.contains("pm enable com.miui.home/.launcher.Launcher"))
    }

    @Test
    fun selectsHubStreamingAsrFirstEvenWithoutSystemSpeechServiceAndEvaluatesVadTimeouts() {
        // ColorOS / HyperOS without Google Speech Services still uses Hub Streaming ASR when connected
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceSttBackend.HubStreamingAsr,
            AstmoraRobotVoiceEngine.selectVoiceSttBackend(hasHubServer = true, hasSystemSpeech = false),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceSttBackend.HubStreamingAsr,
            AstmoraRobotVoiceEngine.selectVoiceSttBackend(hasHubServer = true, hasSystemSpeech = true),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceSttBackend.SystemSpeechRecognizer,
            AstmoraRobotVoiceEngine.selectVoiceSttBackend(hasHubServer = false, hasSystemSpeech = true),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceSttBackend.Unavailable,
            AstmoraRobotVoiceEngine.selectVoiceSttBackend(hasHubServer = false, hasSystemSpeech = false),
        )

        // Adaptive VAD end-of-speech timeout decisions
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.KeepListening,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = false,
                hasPartialText = false,
                spokenMs = 3_000L,
                silenceMs = 3_000L,
            ),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.CancelNoSpeech,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = false,
                hasPartialText = false,
                spokenMs = 9_200L,
                silenceMs = 9_200L,
            ),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.KeepListening,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = true,
                hasPartialText = true,
                spokenMs = 1_500L,
                silenceMs = 700L,
            ),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.FinishAndRecognize,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = true,
                hasPartialText = true,
                spokenMs = 1_600L,
                silenceMs = 1_200L,
            ),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.FinishAndRecognize,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = true,
                hasPartialText = false,
                spokenMs = 2_400L,
                silenceMs = 1_600L,
            ),
        )
    }
}
