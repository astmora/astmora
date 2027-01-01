import org.jetbrains.kotlin.gradle.dsl.JvmTarget
import java.io.FileInputStream
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
}

val releaseDay: String = LocalDate.now(ZoneId.of("Asia/Shanghai"))
    .format(DateTimeFormatter.BASIC_ISO_DATE)
val versionStateFile = rootProject.file("version-state.json")
val versionStateText = if (versionStateFile.exists()) versionStateFile.readText() else ""
val parsedDay = Regex(""""day"\s*:\s*"(\d{8})"""").find(versionStateText)?.groupValues?.get(1)
val parsedSequence = Regex(""""sequence"\s*:\s*(\d+)""").find(versionStateText)?.groupValues?.get(1)?.toIntOrNull()
val versionSequence = if (parsedDay == releaseDay && parsedSequence != null) parsedSequence else 1
if (versionSequence !in 1..99) {
    throw GradleException("当日 Android 构建序号必须在 1..99：$versionSequence")
}

val explicitVersionCode: Int? = providers.gradleProperty("versionCode").orNull
    ?.trim()?.toIntOrNull()
    ?: System.getenv("ASTMORA_ANDROID_VERSION_CODE")?.trim()?.toIntOrNull()
val explicitVersionName: String? = providers.gradleProperty("versionName").orNull
    ?.trim()?.takeIf { it.isNotEmpty() }
    ?: System.getenv("ASTMORA_ANDROID_VERSION_NAME")?.trim()?.takeIf { it.isNotEmpty() }

val resolvedVersionCode: Int = explicitVersionCode
    ?: "$releaseDay${versionSequence.toString().padStart(2, '0')}".toInt()
val resolvedVersionName: String = explicitVersionName
    ?: "1.0.$releaseDay.$versionSequence"

val defaultApiBase: String = (System.getenv("ASTMORA_API_BASE_URL") ?: "http://127.0.0.1:8000")
    .replace("\\", "\\\\")
    .replace("\"", "\\\"")
val defaultReleasesBase: String = (System.getenv("ASTMORA_RELEASES_BASE_URL") ?: "https://dl.astmora.ai")
    .replace("\\", "\\\\")
    .replace("\"", "\\\"")
val overrideReleasesAppSlug: String? = System.getenv("ASTMORA_RELEASES_APP_SLUG")
    ?.trim()?.takeIf { it.isNotEmpty() }
    ?.replace("\\", "\\\\")
    ?.replace("\"", "\\\"")

val keystoreProps = Properties().apply {
    val propFile = rootProject.file("keystore.properties")
    if (propFile.exists()) {
        FileInputStream(propFile).use { load(it) }
    }
}
val releaseStoreFilePath: String? = (
    System.getenv("ASTMORA_RELEASE_STORE_FILE")
        ?: keystoreProps.getProperty("storeFile")
)?.trim()?.takeIf { it.isNotEmpty() }
val releaseStorePassword: String? = (
    System.getenv("ASTMORA_RELEASE_STORE_PASSWORD")
        ?: keystoreProps.getProperty("storePassword")
)?.takeIf { it.isNotEmpty() }
val releaseKeyAlias: String? = (
    System.getenv("ASTMORA_RELEASE_KEY_ALIAS")
        ?: keystoreProps.getProperty("keyAlias")
)?.trim()?.takeIf { it.isNotEmpty() }
val releaseKeyPassword: String? = (
    System.getenv("ASTMORA_RELEASE_KEY_PASSWORD")
        ?: keystoreProps.getProperty("keyPassword")
)?.takeIf { it.isNotEmpty() }
val hasReleaseSigning: Boolean =
    releaseStoreFilePath != null &&
        releaseStorePassword != null &&
        releaseKeyAlias != null &&
        releaseKeyPassword != null

android {
    namespace = "ai.astmora.workbench"
    compileSdk = 36

    defaultConfig {
        applicationId = "ai.astmora"
        minSdk = 26
        targetSdk = 36
        versionCode = resolvedVersionCode
        versionName = resolvedVersionName
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("String", "ASTMORA_API_BASE", "\"$defaultApiBase\"")
        buildConfigField("String", "RELEASES_BASE_URL", "\"$defaultReleasesBase\"")
        buildConfigField("String", "RELEASES_PLATFORM", "\"android-arm64\"")
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    flavorDimensions += "channel"
    productFlavors {
        create("stable") {
            dimension = "channel"
            isDefault = true
            val slug = overrideReleasesAppSlug ?: "astmora"
            buildConfigField("String", "RELEASES_APP_SLUG", "\"$slug\"")
            buildConfigField("String", "RELEASES_CHANNEL", "\"stable\"")
            buildConfigField("String", "RELEASE_TRACK_LABEL", "\"正式版\"")
        }
        create("dev") {
            dimension = "channel"
            applicationIdSuffix = ".dev"
            if (!resolvedVersionName.endsWith("-dev")) {
                versionNameSuffix = "-dev"
            }
            val slug = overrideReleasesAppSlug ?: "astmora-dev"
            buildConfigField("String", "RELEASES_APP_SLUG", "\"$slug\"")
            buildConfigField("String", "RELEASES_CHANNEL", "\"dev\"")
            buildConfigField("String", "RELEASE_TRACK_LABEL", "\"开发版\"")
        }
    }

    buildFeatures {
        buildConfig = true
        compose = true
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = rootProject.file(releaseStoreFilePath!!)
                storePassword = releaseStorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            val allowDebugReleaseSigning =
                providers.gradleProperty("astmoraAllowDebugReleaseSigning")
                    .orElse(providers.environmentVariable("ASTMORA_ALLOW_DEBUG_RELEASE_SIGNING"))
                    .map { it.equals("true", ignoreCase = true) || it == "1" }
                    .getOrElse(false)
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            } else if (allowDebugReleaseSigning) {
                logger.warn(
                    "ASTMORA_RELEASE_STORE_FILE / keystore.properties not set; using debug signing because astmoraAllowDebugReleaseSigning=true.",
                )
                signingConfig = signingConfigs.getByName("debug")
            } else {
                // Fail-fast only when a release assemble/bundle task is actually requested
                // (so JVM unit tests & debug builds work cleanly without a release keystore).
                val isReleasePackageTask = gradle.startParameter.taskNames.any { name ->
                    val low = name.lowercase()
                    low.contains("release") && (low.contains("assemble") || low.contains("bundle"))
                }
                if (isReleasePackageTask) {
                    throw org.gradle.api.GradleException(
                        "Release signing keystore not configured! Set ASTMORA_RELEASE_STORE_FILE / keystore.properties " +
                            "(or pass -PastmoraAllowDebugReleaseSigning=true for local dev only).",
                    )
                }
            }
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_21)
    }
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.foundation)
    implementation(libs.androidx.compose.animation)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material.icons.core)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.core.splashscreen)
    implementation(libs.androidx.profileinstaller)
    implementation(libs.okhttp)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.mlkit.text.recognition.chinese)
    implementation(libs.shizuku.api)
    implementation(libs.shizuku.provider)
    implementation(libs.zxing.android.embedded)

    testImplementation(libs.junit)
    androidTestImplementation(libs.androidx.junit)
    androidTestImplementation(libs.androidx.espresso.core)
}
