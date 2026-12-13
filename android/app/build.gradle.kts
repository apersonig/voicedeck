plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "app.voicedeck.mobile"
    compileSdk = 35

    defaultConfig {
        applicationId = "app.voicedeck.mobile"
        minSdk = 29
        targetSdk = 35
        // Releases pass the version from the git tag, e.g. -PappVersion=0.2.0 -PappCode=200.
        versionCode = (project.findProperty("appCode") as String?)?.toInt() ?: 1
        versionName = (project.findProperty("appVersion") as String?) ?: "0.1.0"
    }

    // One fixed key for every build, so a new APK installs over the old one instead of being
    // refused for having a different signature. It is only for this private project.
    signingConfigs {
        create("deck") {
            storeFile = file("../voicedeck.keystore")
            storePassword = "voicedeck"
            keyAlias = "voicedeck"
            keyPassword = "voicedeck"
        }
    }

    buildTypes {
        debug {
            signingConfig = signingConfigs.getByName("deck")
        }
        release {
            isMinifyEnabled = false
            // Same fixed key as debug, so a new APK installs over the old one.
            signingConfig = signingConfigs.getByName("deck")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        compose = true
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")

    implementation("com.squareup.okhttp3:okhttp:4.12.0")

    testImplementation("junit:junit:4.13.2")

    // Offline speech recognition (no Google services needed).
    implementation("net.java.dev.jna:jna:5.13.0@aar")
    implementation("com.alphacephei:vosk-android:0.3.47")
}
