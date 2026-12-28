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
                spokenMs = 800L,
                silenceMs = 420L,
            ),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.FinishAndRecognize,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = true,
                hasPartialText = true,
                spokenMs = 900L,
                silenceMs = 600L,
            ),
        )
        assertEquals(
            AstmoraRobotVoiceEngine.Companion.VoiceTurnVadDecision.FinishAndRecognize,
            AstmoraRobotVoiceEngine.evaluateVoiceTurnTimeout(
                speechDetected = true,
                hasPartialText = false,
                spokenMs = 1_200L,
                silenceMs = 900L,
            ),
        )

        // Persistent WS /api/voice/session URL builder + early first-clause splitting + local instant clock/battery
        val wsUrl = AstmoraRobotVoiceEngine.buildHubVoiceSessionWsUrl(
            baseUrl = "http://127.0.0.1:41051/",
            deviceToken = "tok123",
            agentId = "intelligence-hub",
        )
        assertTrue(wsUrl.startsWith("ws://127.0.0.1:41051/api/voice/session?"))
        assertTrue(wsUrl.contains("agent_id=intelligence-hub"))
        assertTrue(wsUrl.contains("tts_format=pcm"))
        assertTrue(wsUrl.contains("defer_actions=true"))

        val sb = StringBuilder("晚上好呀老板，今天辛苦了一天")
        val beforePeriod = AstmoraRobotVoiceEngine.extractCompleteSentences(sb, isFirstClause = true)
        assertEquals(emptyList<String>(), beforePeriod)
        sb.append("，想聊点什么呢？")
        val fullSentence = AstmoraRobotVoiceEngine.extractCompleteSentences(sb, isFirstClause = true)
        assertEquals(listOf("晚上好呀老板，今天辛苦了一天，想聊点什么呢？"), fullSentence)
        assertEquals("", sb.toString())

        val batteryReply = AstmoraRobotVoiceEngine.resolveInstantLocalDeviceReply(
            input = "手机电量多少？",
            nowMs = 1798120000000L,
            batteryPercent = 84,
            isCharging = true,
        )
        assertEquals("当前电量 84%，正在充电。", batteryReply)
        assertEquals(
            null,
            AstmoraRobotVoiceEngine.resolveInstantLocalDeviceReply(
                input = "帮我查一下今天北京天气",
                nowMs = 1798120000000L,
                batteryPercent = 84,
                isCharging = false,
            ),
        )

        // WS TTS fallback guard: never fire duplicate HTTP TTS when WS already streamed PCM or when muted
        assertFalse(
            AstmoraRobotVoiceEngine.shouldFallbackToHttpTts(
                ttsMuted = true,
                wsTtsConfigured = true,
                wsQueuedAudio = false,
                wsTtsFailed = true,
            ),
        )
        assertFalse(
            AstmoraRobotVoiceEngine.shouldFallbackToHttpTts(
                ttsMuted = false,
                wsTtsConfigured = true,
                wsQueuedAudio = true,
                wsTtsFailed = false,
            ),
        )
        assertTrue(
            AstmoraRobotVoiceEngine.shouldFallbackToHttpTts(
                ttsMuted = false,
                wsTtsConfigured = false,
                wsQueuedAudio = false,
                wsTtsFailed = false,
            ),
        )
        assertTrue(
            AstmoraRobotVoiceEngine.shouldFallbackToHttpTts(
                ttsMuted = false,
                wsTtsConfigured = true,
                wsQueuedAudio = false,
                wsTtsFailed = true,
            ),
        )

        // Continuous full-duplex WS URL & natural voice exit phrases
        val continuousUrl = AstmoraRobotVoiceEngine.buildHubVoiceSessionWsUrl(
            baseUrl = "http://127.0.0.1:44893",
            deviceToken = "tok123",
            agentId = "intelligence-hub",
            continuous = true,
        )
        assertTrue(continuousUrl.contains("continuous=true"))
        assertTrue(continuousUrl.contains("tts_format=pcm"))
        assertTrue(continuousUrl.contains("defer_actions=true"))
        assertFalse(wsUrl.contains("continuous=true"))

        assertTrue(AstmoraRobotVoiceEngine.isEndContinuousVoiceCommand("拜拜！"))
        assertTrue(AstmoraRobotVoiceEngine.isEndContinuousVoiceCommand("先这样吧。"))
        assertTrue(AstmoraRobotVoiceEngine.isEndContinuousVoiceCommand("退下"))
        assertTrue(AstmoraRobotVoiceEngine.isEndContinuousVoiceCommand("结束对话"))
        assertFalse(AstmoraRobotVoiceEngine.isEndContinuousVoiceCommand("帮我打开微信"))
        assertFalse(AstmoraRobotVoiceEngine.isEndContinuousVoiceCommand("今天天气怎么样"))
    }

    @Test
    fun resolvesPagerAlignmentAndVerticalGestureMutualExclusion() {
        // Already cleanly aligned -> no snap needed
        assertEquals(null, resolveSettledPagerPage(currentPage = 1, currentPageOffsetFraction = 0f, pageCount = 3))
        assertEquals(null, resolveSettledPagerPage(currentPage = 1, currentPageOffsetFraction = -0.004f, pageCount = 3))

        // Interrupted halfway between Negative-One Hub (0) and Home (1) snaps to nearest integer page
        assertEquals(1, resolveSettledPagerPage(currentPage = 1, currentPageOffsetFraction = -0.35f, pageCount = 3))
        assertEquals(0, resolveSettledPagerPage(currentPage = 1, currentPageOffsetFraction = -0.62f, pageCount = 3))
        assertEquals(0, resolveSettledPagerPage(currentPage = 0, currentPageOffsetFraction = 0.42f, pageCount = 3))
        assertEquals(1, resolveSettledPagerPage(currentPage = 0, currentPageOffsetFraction = 0.58f, pageCount = 3))

        // Clamps edge overscroll and handles NaN safely
        assertEquals(0, resolveSettledPagerPage(currentPage = 0, currentPageOffsetFraction = -0.4f, pageCount = 3))
        assertEquals(2, resolveSettledPagerPage(currentPage = 2, currentPageOffsetFraction = 0.4f, pageCount = 3))
        assertEquals(1, resolveSettledPagerPage(currentPage = 1, currentPageOffsetFraction = Float.NaN, pageCount = 3))

        // Vertical swipe-up drawer must wait when horizontal pager is meaningfully offset
        assertTrue(isPagerAlignedForVerticalGesture(currentPageOffsetFraction = 0f, isPagerScrolling = false))
        assertTrue(isPagerAlignedForVerticalGesture(currentPageOffsetFraction = -0.04f, isPagerScrolling = true))
        assertFalse(isPagerAlignedForVerticalGesture(currentPageOffsetFraction = -0.18f, isPagerScrolling = true))
        assertFalse(isPagerAlignedForVerticalGesture(currentPageOffsetFraction = 0.25f, isPagerScrolling = false))
        assertFalse(isPagerAlignedForVerticalGesture(currentPageOffsetFraction = Float.NaN, isPagerScrolling = false))
    }

    @Test
    fun insertsMovesAndResolvesDragAndDropTargetsAccurately() {
        // Insert new app from App Drawer into exact Home slot
        val baseHome = listOf("a", "b", "c", "d")
        assertEquals(
            listOf("a", "new_app", "b", "c", "d"),
            AstmoraLauncherPreferences.insertOrMovePackageAt(baseHome, "new_app", targetIndex = 1),
        )
        // Reorder existing Home app forward & backward without duplicates
        assertEquals(
            listOf("c", "a", "b", "d"),
            AstmoraLauncherPreferences.insertOrMovePackageAt(baseHome, "c", targetIndex = 0),
        )
        assertEquals(
            listOf("b", "c", "d", "a"),
            AstmoraLauncherPreferences.insertOrMovePackageAt(baseHome, "a", targetIndex = 99),
        )

        // Dock drop: reorder existing Dock app without eviction
        val baseDock = listOf("d0", "d1", "d2", "d3", "d4")
        val reorderDock = LauncherDragMath.resolveDockDrop(baseDock, "d4", targetIndex = 1, maxDockCount = 5)
        assertEquals(listOf("d0", "d4", "d1", "d2", "d3"), reorderDock.updatedDockPackages)
        assertEquals(null, reorderDock.evictedPackage)

        // Dock drop: insert new app from Drawer/Home into full 5-slot Dock evicts trailing slot cleanly
        val insertDock = LauncherDragMath.resolveDockDrop(baseDock, "fresh", targetIndex = 2, maxDockCount = 5)
        assertEquals(listOf("d0", "d1", "fresh", "d2", "d3"), insertDock.updatedDockPackages)
        assertEquals("d4", insertDock.evictedPackage)

        // Hit-testing priority: Remove pill (Home/Dock only) > Dock > Folder center > Home slot > Append
        val removeZone = LauncherDragMath.BoundsEntry(Unit, 200f, 40f, 600f, 120f)
        val dockBox = LauncherDragMath.BoundsEntry(Unit, 40f, 1800f, 960f, 2000f)
        val dockSlots = listOf(
            LauncherDragMath.BoundsEntry(0, 60f, 1820f, 220f, 1980f),
            LauncherDragMath.BoundsEntry(1, 240f, 1820f, 400f, 1980f),
        )
        val folders = listOf(
            LauncherDragMath.BoundsEntry(LauncherDropTarget.FolderTile("f1", "工具"), 60f, 500f, 220f, 680f),
        )
        val homeSlots = listOf(
            LauncherDragMath.BoundsEntry(LauncherDropTarget.HomeAppSlot(0, page = 1), 260f, 500f, 420f, 680f),
            LauncherDragMath.BoundsEntry(LauncherDropTarget.HomeAppSlot(1, page = 1), 460f, 500f, 620f, 680f),
        )

        // Home drag into top Remove zone -> RemoveFromHome
        assertEquals(
            LauncherDropTarget.RemoveFromHome,
            LauncherDragMath.hitTestTarget(
                x = 400f,
                y = 80f,
                source = LauncherDragSource.HomeGrid,
                activePage = 1,
                removeZone = removeZone,
                dockContainer = dockBox,
                dockSlots = dockSlots,
                folderSlots = folders,
                homeSlots = homeSlots,
                appendIndexForPage = 2,
                magneticRadiusPx = 90f,
            ),
        )
        // App Drawer drag over top Remove zone must NOT remove (falls back to HomePageAppend)
        assertEquals(
            LauncherDropTarget.HomePageAppend(page = 1, appendIndex = 2),
            LauncherDragMath.hitTestTarget(
                x = 400f,
                y = 80f,
                source = LauncherDragSource.AppDrawer,
                activePage = 1,
                removeZone = removeZone,
                dockContainer = dockBox,
                dockSlots = dockSlots,
                folderSlots = folders,
                homeSlots = homeSlots,
                appendIndexForPage = 2,
                magneticRadiusPx = 90f,
            ),
        )
        // Drag over Dock slot 1 -> DockSlot(1)
        assertEquals(
            LauncherDropTarget.DockSlot(1),
            LauncherDragMath.hitTestTarget(
                x = 320f,
                y = 1900f,
                source = LauncherDragSource.AppDrawer,
                activePage = 1,
                removeZone = removeZone,
                dockContainer = dockBox,
                dockSlots = dockSlots,
                folderSlots = folders,
                homeSlots = homeSlots,
                appendIndexForPage = 2,
                magneticRadiusPx = 90f,
            ),
        )
        // Drag onto Folder center -> FolderTile("f1")
        assertEquals(
            LauncherDropTarget.FolderTile("f1", "工具"),
            LauncherDragMath.hitTestTarget(
                x = 140f,
                y = 590f,
                source = LauncherDragSource.AppDrawer,
                activePage = 1,
                removeZone = removeZone,
                dockContainer = dockBox,
                dockSlots = dockSlots,
                folderSlots = folders,
                homeSlots = homeSlots,
                appendIndexForPage = 2,
                magneticRadiusPx = 90f,
            ),
        )
        // Drag onto Home slot 1 -> HomeAppSlot(1, page = 1)
        assertEquals(
            LauncherDropTarget.HomeAppSlot(1, page = 1),
            LauncherDragMath.hitTestTarget(
                x = 540f,
                y = 590f,
                source = LauncherDragSource.HomeGrid,
                activePage = 1,
                removeZone = removeZone,
                dockContainer = dockBox,
                dockSlots = dockSlots,
                folderSlots = folders,
                homeSlots = homeSlots,
                appendIndexForPage = 2,
                magneticRadiusPx = 90f,
            ),
        )
    }

    @Test
    fun computesCircularMultiPageDockWrappingAndShortestJump() {
        // Initial virtual page aligns cleanly to logical page 0 across 1..4 pages
        for (pages in 1..4) {
            val init = LauncherCircularDockMath.initialVirtualPage(pages)
            assertEquals(0, LauncherCircularDockMath.logicalPageIndex(init, pages))
        }

        // Circular wrapping works infinitely in both forward and backward directions
        assertEquals(0, LauncherCircularDockMath.logicalPageIndex(0, 3))
        assertEquals(1, LauncherCircularDockMath.logicalPageIndex(1, 3))
        assertEquals(2, LauncherCircularDockMath.logicalPageIndex(2, 3))
        assertEquals(0, LauncherCircularDockMath.logicalPageIndex(3, 3))
        assertEquals(2, LauncherCircularDockMath.logicalPageIndex(-1, 3))
        assertEquals(1, LauncherCircularDockMath.logicalPageIndex(-2, 3))

        // Shortest arc on 3-page circular Dock: from logical 2 -> logical 0 goes +1 (not -2!)
        val start3 = LauncherCircularDockMath.initialVirtualPage(3) // logical 0
        val atPage2 = start3 + 2 // logical 2
        assertEquals(
            atPage2 + 1,
            LauncherCircularDockMath.shortestVirtualTargetForLogicalPage(atPage2, targetLogicalPage = 0, realPageCount = 3),
        )
        // From logical 0 -> logical 2 goes -1 (not +2!)
        assertEquals(
            start3 - 1,
            LauncherCircularDockMath.shortestVirtualTargetForLogicalPage(start3, targetLogicalPage = 2, realPageCount = 3),
        )

        // Multi-page Dock resolution avoids stealing Home grid apps for auto-filled Page 2 slots
        val dock10 = LauncherAppRepository.resolveDockApps(
            apps = sampleApps,
            pinnedPackages = listOf("com.tencent.mm"),
            selfPackage = "ai.astmora",
            maxCount = 10,
            avoidDefaultFillPackages = setOf("com.android.settings", "com.example.calc"),
        )
        assertEquals(10, dock10.size)
        assertEquals("com.tencent.mm", dock10[0].packageName)
        assertEquals(2, LauncherCircularDockMath.chunkDockPages(dock10).size)
        // Avoided Home apps should be pushed behind non-Home apps
        assertTrue(dock10.indexOfFirst { it.packageName == "com.android.settings" } >= 8)
    }

    @Test
    fun infersSmartFolderNamesBuildsDrawerIndexAndResolvesLiveContextPill() {
        // Smart folder naming from app categories
        val wechat = LauncherAppEntry("com.tencent.mm", "", "微信")
        val qq = LauncherAppEntry("com.tencent.mobileqq", "", "QQ")
        val bili = LauncherAppEntry("tv.danmaku.bili", "", "哔哩哔哩")
        val douyin = LauncherAppEntry("com.ss.android.ugc.aweme", "", "抖音")
        val customA = LauncherAppEntry("com.foo.bar", "", "甲应用")
        val customB = LauncherAppEntry("com.baz.qux", "", "乙应用")
        assertEquals("社交", LauncherCircularDockMath.inferSmartFolderName(wechat, qq))
        assertEquals("影音", LauncherCircularDockMath.inferSmartFolderName(bili, douyin))
        assertEquals("文件夹", LauncherCircularDockMath.inferSmartFolderName(customA, customB))

        // A–Z Pinyin drawer index map finds first item per section letter
        val ordered = listOf(
            LauncherAppEntry("p1", "", "支付宝"), // Z
            LauncherAppEntry("p2", "", "Astmora"), // A
            LauncherAppEntry("p3", "", "微信"), // W
            LauncherAppEntry("p4", "", "微博"), // W (duplicate section -> keeps index 2)
        )
        val map = buildDrawerLetterIndexMap(ordered)
        assertEquals(0, map["Z"])
        assertEquals(1, map["A"])
        assertEquals(2, map["W"])

        // Live Context Atomic Pill priority: Active execution > Unread > Charging > Host Online > Idle
        val idleAgent = PhoneAgentRunState()
        assertEquals(
            "钉钉 5 条未读 · 问 Astmora",
            resolveLiveContextPillLabel(
                phoneAgentState = idleAgent,
                hasVirtualBg = false,
                topUnreadAppLabel = "钉钉",
                topUnreadCount = 5,
                totalUnreadCount = 5,
                isCharging = true,
                batteryPercent = 80,
                hostConnected = true,
            ),
        )
        assertEquals(
            "钉钉 5 · 共 7 条未读",
            resolveLiveContextPillLabel(
                phoneAgentState = idleAgent,
                hasVirtualBg = false,
                topUnreadAppLabel = "钉钉",
                topUnreadCount = 5,
                totalUnreadCount = 7,
                isCharging = false,
                batteryPercent = 80,
                hostConnected = true,
            ),
        )
        assertEquals(
            "充电中 88% · 问 Astmora",
            resolveLiveContextPillLabel(
                phoneAgentState = idleAgent,
                hasVirtualBg = false,
                topUnreadAppLabel = null,
                topUnreadCount = 0,
                totalUnreadCount = 0,
                isCharging = true,
                batteryPercent = 88,
                hostConnected = true,
            ),
        )
        assertEquals(
            "主机在线 · 问 Astmora",
            resolveLiveContextPillLabel(
                phoneAgentState = idleAgent,
                hasVirtualBg = false,
                topUnreadAppLabel = null,
                topUnreadCount = 0,
                totalUnreadCount = 0,
                isCharging = false,
                batteryPercent = 88,
                hostConnected = true,
            ),
        )
        assertEquals(
            "问 Astmora",
            resolveLiveContextPillLabel(
                phoneAgentState = idleAgent,
                hasVirtualBg = false,
                topUnreadAppLabel = null,
                topUnreadCount = 0,
                totalUnreadCount = 0,
                isCharging = false,
                batteryPercent = 88,
                hostConnected = false,
            ),
        )
        assertEquals(LauncherBadgeStyle.Dot, LauncherBadgeStyle.fromKey("dot"))
        assertEquals(LauncherSwipeDownAction.Search, LauncherSwipeDownAction.fromKey("search"))
    }

    @Test
    fun groupsHalfSquareWidgetsClassifiesAppsAnchorsPopoversAndRoundTripsLayoutBackup() {
        // 1. 2x2 HalfSquare widget pairing & size cycling
        assertEquals(LauncherWidgetSize.HalfSquare, LauncherWidgetSize.Compact.next())
        assertEquals(LauncherWidgetSize.Medium, LauncherWidgetSize.HalfSquare.next())
        val widgets = listOf(
            LauncherWidgetEntry(1, LauncherWidgetSize.HalfSquare),
            LauncherWidgetEntry(2, LauncherWidgetSize.HalfSquare),
            LauncherWidgetEntry(3, LauncherWidgetSize.Medium),
            LauncherWidgetEntry(4, LauncherWidgetSize.HalfSquare),
            LauncherWidgetEntry(5, LauncherWidgetSize.Compact),
            LauncherWidgetEntry(6, LauncherWidgetSize.HalfSquare),
            LauncherWidgetEntry(7, LauncherWidgetSize.HalfSquare),
        )
        val rows = groupWidgetsIntoRows(widgets)
        assertEquals(5, rows.size)
        assertEquals(listOf(1, 2), rows[0].map { it.appWidgetId })
        assertEquals(listOf(3), rows[1].map { it.appWidgetId })
        assertEquals(listOf(4), rows[2].map { it.appWidgetId })
        assertEquals(listOf(5), rows[3].map { it.appWidgetId })
        assertEquals(listOf(6, 7), rows[4].map { it.appWidgetId })

        // 2. Local Smart App Category classifier
        assertEquals(
            LauncherAppCategory.Social,
            LauncherAppClassifier.classify(LauncherAppEntry("com.tencent.mm", "", "微信")),
        )
        assertEquals(
            LauncherAppCategory.Work,
            LauncherAppClassifier.classify(LauncherAppEntry("com.ss.android.lark", "", "飞书")),
        )
        assertEquals(
            LauncherAppCategory.Media,
            LauncherAppClassifier.classify(LauncherAppEntry("tv.danmaku.bili", "", "哔哩哔哩")),
        )
        assertEquals(
            LauncherAppCategory.Life,
            LauncherAppClassifier.classify(LauncherAppEntry("com.eg.android.AlipayGphone", "", "支付宝")),
        )
        assertEquals(
            LauncherAppCategory.Tools,
            LauncherAppClassifier.classify(LauncherAppEntry("com.example.calc", "", "科学计算器")),
        )

        // 3. Anchored context popover placement (opens above bottom/Dock, below top, clamps left/right edges)
        val dockPopover = resolveContextPopoverPlacement(
            anchorLeft = 20,
            anchorTop = 2100,
            anchorRight = 180,
            anchorBottom = 2280,
            screenWidthPx = 1080,
            screenHeightPx = 2400,
            popoverWidthPx = 700,
            popoverHeightPx = 560,
            marginPx = 36,
            topSafePx = 120,
            bottomSafePx = 140,
            gapPx = 24,
        )
        assertTrue(dockPopover.opensAbove)
        assertEquals(36, dockPopover.xPx) // clamped to left margin
        assertEquals(2100 - 560 - 24, dockPopover.yPx)

        val topRightPopover = resolveContextPopoverPlacement(
            anchorLeft = 880,
            anchorTop = 220,
            anchorRight = 1040,
            anchorBottom = 400,
            screenWidthPx = 1080,
            screenHeightPx = 2400,
            popoverWidthPx = 700,
            popoverHeightPx = 560,
            marginPx = 36,
            topSafePx = 120,
            bottomSafePx = 140,
            gapPx = 24,
        )
        assertFalse(topRightPopover.opensAbove)
        assertEquals(1080 - 700 - 36, topRightPopover.xPx) // clamped to right margin
        assertEquals(400 + 24, topRightPopover.yPx)

        // 4. Desktop layout JSON backup & restore round-trip + malformed JSON safety
        val cfg = LauncherConfig(
            backdropStyle = LauncherBackdropStyle.Immersive,
            defaultHomePage = 1,
            showHomeClock = false,
            showHomeLabels = false,
            showDockLabels = true,
            showAstmoraMeshCard = false,
            gridColumns = 5,
            badgeStyle = LauncherBadgeStyle.Dot,
            swipeDownAction = LauncherSwipeDownAction.Search,
            dockPageCount = 3,
            homeApps = listOf("com.tencent.mm", "tv.danmaku.bili"),
            hiddenPackages = setOf("com.example.calc"),
            folders = listOf(LauncherFolderEntry("f1", "社交", listOf("com.tencent.mm", "com.tencent.mobileqq"))),
        )
        val backupJson = AstmoraLauncherPreferences.serializeLayoutBackup(
            config = cfg,
            dockPinnedApps = listOf("com.android.dialer", "ai.astmora", "com.android.dialer"),
        )
        val parsed = AstmoraLauncherPreferences.parseLayoutBackup(backupJson)
        assertTrue(parsed != null)
        assertEquals(LauncherBackdropStyle.Immersive.key, parsed!!.backdropStyle)
        assertEquals(false, parsed.showHomeClock)
        assertEquals(false, parsed.showAstmoraMeshCard)
        assertEquals(5, parsed.gridColumns)
        assertEquals(3, parsed.dockPageCount)
        assertEquals(listOf("com.android.dialer", "ai.astmora"), parsed.dockPinnedApps)
        assertEquals(listOf("com.tencent.mm", "tv.danmaku.bili"), parsed.homeApps)
        assertEquals(listOf("com.example.calc"), parsed.hiddenPackages)
        assertEquals(1, parsed.folders.size)
        assertEquals("社交", parsed.folders[0].name)

        // Malformed / non-JSON safety
        assertEquals(null, AstmoraLauncherPreferences.parseLayoutBackup(null))
        assertEquals(null, AstmoraLauncherPreferences.parseLayoutBackup("not json"))
        assertEquals(null, AstmoraLauncherPreferences.parseLayoutBackup("{broken"))
    }

    @Test
    fun shouldDismissLauncherImeOnlyOnPlainHomeDesktopPages() {
        // Page 1 & Page 2 with no drawer/modal open -> must dismiss any lingering IME
        assertTrue(shouldDismissLauncherIme(currentPage = 1, drawerOpen = false, modalOverlayOpen = false))
        assertTrue(shouldDismissLauncherIme(currentPage = 2, drawerOpen = false, modalOverlayOpen = false))

        // Page 0 (Negative-One Hub chat input), App Drawer search, or Modal overlays (AI sheet / folder rename) -> keep IME
        assertFalse(shouldDismissLauncherIme(currentPage = 0, drawerOpen = false, modalOverlayOpen = false))
        assertFalse(shouldDismissLauncherIme(currentPage = 1, drawerOpen = true, modalOverlayOpen = false))
        assertFalse(shouldDismissLauncherIme(currentPage = 1, drawerOpen = false, modalOverlayOpen = true))
        assertFalse(shouldDismissLauncherIme(currentPage = 2, drawerOpen = true, modalOverlayOpen = true))
    }

    @Test
    fun supportsPlayfulClockStylesIconShapesBuddyWhispersFocusTimerAndSmartAutoOrganize() {
        // Clock style cycling & parsing
        assertEquals(LauncherClockStyle.Stacked, LauncherClockStyle.Editorial.next())
        assertEquals(LauncherClockStyle.Flip, LauncherClockStyle.Stacked.next())
        assertEquals(LauncherClockStyle.Minimal, LauncherClockStyle.Flip.next())
        assertEquals(LauncherClockStyle.Editorial, LauncherClockStyle.Minimal.next())
        assertEquals(LauncherClockStyle.Flip, LauncherClockStyle.fromKey("flip"))
        assertEquals(LauncherClockStyle.Editorial, LauncherClockStyle.fromKey("unknown"))

        // Icon shape parsing
        assertEquals(LauncherIconShape.Pebble, LauncherIconShape.fromKey("pebble"))
        assertEquals(LauncherIconShape.Circle, LauncherIconShape.fromKey("circle"))
        assertEquals(LauncherIconShape.Squircle, LauncherIconShape.fromKey("bad"))

        // Focus countdown formatting
        assertEquals("25:00", formatFocusCountdown(1500))
        assertEquals("04:09", formatFocusCountdown(249))
        assertEquals("00:00", formatFocusCountdown(-5))

        // Desktop Mini Buddy situational & easter-egg whispers
        val lowBat = resolveDesktopBuddyWhisper(1, isGirl = false, hourOfDay = 15, batteryPercent = 12, isCharging = false, onlineMeshCount = 0, unreadCount = 0)
        assertTrue(lowBat.contains("12%"))
        val dizzy = resolveDesktopBuddyWhisper(5, isGirl = true, hourOfDay = 15, batteryPercent = 80, isCharging = false, onlineMeshCount = 1, unreadCount = 0)
        assertTrue(dizzy.contains("晕"))

        // Smart auto-organize groups categories with >=2 apps and keeps singletons loose
        val loose = listOf(
            LauncherAppEntry("com.tencent.mm", ".Main", "微信"),
            LauncherAppEntry("com.tencent.mobileqq", ".Main", "QQ"),
            LauncherAppEntry("tv.danmaku.bili", ".Main", "Bilibili"),
            LauncherAppEntry("com.ss.android.ugc.aweme", ".Main", "抖音"),
            LauncherAppEntry("com.eg.android.AlipayGphone", ".Main", "支付宝"),
        )
        val plan = AstmoraLauncherPreferences.buildSmartAutoFolders(loose, emptyList())
        assertEquals(4, plan.groupedCount)
        assertEquals(2, plan.folders.size)
        assertEquals(listOf("com.eg.android.AlipayGphone"), plan.remainingLoosePackages)

        // Backup serialization preserves clockStyle, iconShape, showDesktopBuddy, showFocusTimerCard
        val backupJson = AstmoraLauncherPreferences.serializeLayoutBackup(
            config = LauncherConfig(
                clockStyle = LauncherClockStyle.Flip,
                iconShape = LauncherIconShape.Pebble,
                showDesktopBuddy = false,
                showFocusTimerCard = false,
            ),
            dockPinnedApps = emptyList(),
        )
        val parsed = AstmoraLauncherPreferences.parseLayoutBackup(backupJson)!!
        assertEquals("flip", parsed.clockStyle)
        assertEquals("pebble", parsed.iconShape)
        assertFalse(parsed.showDesktopBuddy)
        assertFalse(parsed.showFocusTimerCard)
    }
}
