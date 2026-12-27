# Keep Android components and services declared or invoked dynamically
-keep class ai.astmora.workbench.MainActivity { *; }
-keep class ai.astmora.workbench.ComposeHostActivity { *; }
-keep class ai.astmora.workbench.RemoteDesktopActivity { *; }
-keep class ai.astmora.workbench.IncomingCallActivity { *; }
-keep class ai.astmora.workbench.ControlProjectionPermissionActivity { *; }
-keep class ai.astmora.workbench.IncomingCallActionReceiver { *; }
-keep class ai.astmora.workbench.RemoteControlActionReceiver { *; }
-keep class ai.astmora.workbench.WorkbenchViewModel { <init>(); }
-keep class ai.astmora.workbench.AstmoraAccessibilityService { *; }
-keep class ai.astmora.workbench.AstmoraBridgeService { *; }
-keep class ai.astmora.workbench.AstmoraOverlayService { *; }
-keep class ai.astmora.workbench.OverlayMiniWindowLauncher { *; }
-keep class ai.astmora.workbench.ChatScreenCaptureService { *; }
-keep class ai.astmora.workbench.GroupScreenShareService { *; }
-keep class ai.astmora.workbench.ControlMediaProjectionService { *; }
-keep class ai.astmora.workbench.AstmoraVpnService { *; }
-keep class ai.astmora.workbench.AstmoraNotificationListenerService { *; }
-keep class ai.astmora.workbench.EmbeddedMeshNative { *; }
-keep class ai.astmora.workbench.launcher.AstmoraHomeActivity { *; }
-keep class ai.astmora.workbench.launcher.AstmoraHomePreviewActivity { *; }
-keep class ai.astmora.workbench.launcher.AstmoraHubOverlayActivity { *; }
-keep class ai.astmora.control.** { *; }
-keep class rikka.shizuku.** { *; }
-keep class com.google.android.accessibility.selecttospeak.SelectToSpeakService { *; }

# Keep kotlinx.serialization serializers & companions
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.SerializationKt
-keep,includedescriptorclasses class ai.astmora.workbench.**$$serializer { *; }
-keepclassmembers class ai.astmora.workbench.** {
    *** Companion;
}
-keepclasseswithmembers class ai.astmora.workbench.** {
    kotlinx.serialization.KSerializer serializer(...);
}

# Keep ML Kit Chinese text recognition
-keep class com.google.mlkit.vision.text.** { *; }

# Optional TLS / platform providers referenced by OkHttp 5
-dontwarn org.conscrypt.**
-dontwarn org.bouncycastle.**
-dontwarn org.openjsse.**
-dontwarn okhttp3.**
