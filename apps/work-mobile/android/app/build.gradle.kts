import groovy.json.JsonOutput
import groovy.json.JsonSlurper

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

val downloadConfig = rootProject.layout.projectDirectory.file("../../../config/downloads.json")
val downloadDefaults = JsonSlurper().parseText(providers.fileContents(downloadConfig).asText.get()) as Map<*, *>

android {
    buildFeatures.buildConfig = true
    namespace = "org.wscif.ai.agent.parapi"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "org.wscif.ai.agent.parapi.mobile"
        minSdk = flutter.minSdkVersion
        targetSdk = flutter.targetSdkVersion
        // Uses the version code from pubspec.yaml. When using split APKs, 1000 * ABI_VERSION
        // is added automatically by Flutter. (https://developer.android.com/studio/build/configure-apk-splits#configure-APK-versions)
        // You can force using the value of versionCode by specifying the `-P force-version-code-ignoring-abi=true`
        // flag during build.
        versionCode = flutter.versionCode
        versionName = flutter.versionName

        for (key in listOf(
            "PARA_PI_UPDATE_METADATA_URL",
            "PARA_PI_UPDATE_RELEASES_URL",
            "PARA_PI_ANDROID_ASSET_REDIRECT_HOSTS",
            "RPI_CDN_BASE_URL",
            "RPI_GITHUB_DOWNLOAD_PREFIX",
        )) {
            val overrideValue = providers.environmentVariable(key).filter {
                key == "PARA_PI_ANDROID_ASSET_REDIRECT_HOSTS" ||
                    key == "RPI_GITHUB_DOWNLOAD_PREFIX" || it.isNotBlank()
            }
            val defaultValue = downloadDefaults[key] as? String
                ?: error("Missing string download default for $key")
            val value = overrideValue.orElse(defaultValue)
            buildConfigField("String", key, JsonOutput.toJson(value.get().trim()))
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

dependencies {
    implementation("com.google.mlkit:common:18.11.0")
    testImplementation("junit:junit:4.13.2")
}

flutter {
    source = "../.."
}
