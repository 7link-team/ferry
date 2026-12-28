import java.util.Base64
import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

val brandDir = rootProject.file("../brand/generated")
val brand = Properties().apply {
    brandDir.resolve("brand.properties").inputStream().use { load(it) }
}

val releaseStore = layout.buildDirectory.file("signing/release.keystore")
val prepareReleaseStore = tasks.register("prepareReleaseStore") {
    doLast {
        val encoded = requireNotNull(System.getenv("MOBILE_ANDROID_KEYSTORE_BASE64")) {
            "Release signing requires MOBILE_ANDROID_KEYSTORE_BASE64"
        }
        val store = releaseStore.get().asFile
        store.parentFile.mkdirs()
        store.writeBytes(Base64.getDecoder().decode(encoded.filterNot { it.isWhitespace() }))
    }
}

tasks.matching { it.name == "validateSigningRelease" || it.name == "preReleaseBuild" }
    .configureEach { dependsOn(prepareReleaseStore) }

android {
    sourceSets.getByName("main").res.srcDir(brandDir.resolve("res"))
    namespace = "app.client.mobile"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = brand.getProperty("applicationId")
        manifestPlaceholders["deepLinkScheme"] = brand.getProperty("deepLinkScheme")
        manifestPlaceholders["releaseVersion"] = System.getenv("CLIENT_RELEASE_VERSION") ?: "local"
        manifestPlaceholders["releaseCommit"] = System.getenv("GITHUB_SHA")?.let { "git:$it" } ?: "local"
        minSdk = 26
        targetSdk = flutter.targetSdkVersion
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    signingConfigs {
        create("release") {
            storeFile = releaseStore.get().asFile
            storePassword = System.getenv("MOBILE_ANDROID_STORE_PASSWORD")
            keyAlias = System.getenv("MOBILE_ANDROID_KEY_ALIAS")
            keyPassword = System.getenv("MOBILE_ANDROID_KEY_PASSWORD")
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName("release")
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}

dependencies {
    implementation("com.google.firebase:firebase-messaging:25.0.1")
    implementation("com.google.android.gms:play-services-base:18.5.0")
}
