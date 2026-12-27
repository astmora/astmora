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

val defaultApiBase: String = (System.getenv("ASTMORA_API_BASE_URL") ?: "http://127.0.0.1:8000")
    .replace("\\", "\\\\")
    .replace("\"", "\\\"")
val defaultReleasesBase: String = (System.getenv("ASTMORA_RELEASES_BASE_URL") ?: "https://dl.astmora.ai")
    .replace("\\", "\\\\")
    .replace("\"", "\\\"")
val defaultReleasesAppSlug: String = (System.getenv("ASTMORA_RELEASES_APP_SLUG") ?: "astmora")
    .replace("\\", "\\\\")
    .replace("\"", "\\\"")
val defaultReleasesChannel: String = (System.getenv("ASTMORA_RELEASES_CHANNEL") ?: "stable")
    .replace("\\", "\\\\")
    .replace("\"", "\\\"")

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
        versionCode = "$releaseDay${versionSequence.toString().padStart(2, '0')}".toInt()
        versionName = "1.0.$releaseDay.$versionSequence"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("String", "ASTMORA_API_BASE", "\"$defaultApiBase\"")
        buildConfigField("String", "RELEASES_BASE_URL", "\"$defaultReleasesBase\"")
        buildConfigField("String", "RELEASES_APP_SLUG", "\"$defaultReleasesAppSlug\"")
        buildConfigField("String", "RELEASES_PLATFORM", "\"android-arm64\"")
        buildConfigField("String", "RELEASES_CHANNEL", "\"$defaultReleasesChannel\"")
        ndk {
            abiFilters += "arm64-v8a"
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
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            } else {
                logger.warn(
                    "ASTMORA_RELEASE_STORE_FILE / keystore.properties not set; falling back to debug signing for local dev release APK only.",
                )
                signingConfig = signingConfigs.getByName("debug")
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
