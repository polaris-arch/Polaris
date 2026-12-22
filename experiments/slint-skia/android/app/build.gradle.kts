plugins { id("com.android.application") version "9.5.3" }

android {
    sourceSets.getByName("main").java.directories.add(
        "../../../../platform/android-fold-geometry/src/main/java"
    )
    namespace = "org.polaris.slintfold"
    compileSdk = 37
    // Identical currently verified NDK selection on all candidate builders.
    ndkVersion = "30.0.16248370"
    sourceSets.getByName("main").jniLibs.setSrcDirs(listOf(layout.buildDirectory.dir("generated/native-jni")))
    defaultConfig {
        applicationId = "org.polaris.slintfold"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
    }
}

dependencies {
    implementation("androidx.core:core:1.17.0")
    implementation("androidx.window:window-java:1.5.1")
}
