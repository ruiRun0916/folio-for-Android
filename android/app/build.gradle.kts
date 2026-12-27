import groovy.json.JsonSlurper

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Parse upstream version metadata from android/UPSTREAM.json
val upstreamJsonFile = rootProject.file("UPSTREAM.json")
require(upstreamJsonFile.isFile) { "Missing ${upstreamJsonFile.absolutePath}" }

@Suppress("UNCHECKED_CAST")
val upstreamMeta = JsonSlurper().parse(upstreamJsonFile) as Map<String, Any>
val upstreamVersion = (upstreamMeta["upstream_version"] as String).trim()
val androidRevision = maxOf(1, (upstreamMeta["android_revision"] as Number).toInt())

val semverRegex = Regex("""^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-.+)?$""")
val semverMatch = semverRegex.matchEntire(upstreamVersion)
    ?: error("Invalid semver upstream_version in UPSTREAM.json: '$upstreamVersion'")

val majorVer = semverMatch.groupValues[1].toInt()
val minorVer = semverMatch.groupValues[2].toInt()
val patchVer = semverMatch.groupValues[3].toInt()

val computedVersionCode = majorVer * 1_000_000 + minorVer * 10_000 + patchVer * 100 + androidRevision
val computedVersionName = if (androidRevision > 1) {
    "$upstreamVersion-r$androidRevision"
} else {
    upstreamVersion
}

val splitAbisEnabled = (findProperty("folioSplitAbis")?.toString()?.toBoolean() == true) ||
    (System.getenv("FOLIO_SPLIT_ABIS")?.equals("true", ignoreCase = true) == true)

val skipRustBuild = (findProperty("folioSkipRustBuild")?.toString()?.toBoolean() == true) ||
    (findProperty("folioSkipRust")?.toString()?.toBoolean() == true) ||
    (System.getenv("FOLIO_SKIP_RUST_BUILD")?.equals("true", ignoreCase = true) == true)

val rustProfile = (findProperty("folioRustProfile")?.toString()?.trim()?.takeIf { it.isNotEmpty() })
    ?: System.getenv("FOLIO_RUST_PROFILE")?.trim()?.takeIf { it.isNotEmpty() }
    ?: "release"

val rustAbis = (findProperty("folioAndroidAbis")?.toString()?.trim()?.takeIf { it.isNotEmpty() })
    ?: System.getenv("FOLIO_ANDROID_ABIS")?.trim()?.takeIf { it.isNotEmpty() }
    ?: "arm64-v8a,armeabi-v7a,x86_64"

val repoRoot = rootProject.projectDir.parentFile
val generatedWebAssetsRoot = layout.buildDirectory.dir("generated/folioAssets")
val generatedRustJniLibs = layout.buildDirectory.dir("generated/rustJniLibs")

val keystorePath = System.getenv("ANDROID_KEYSTORE_PATH")?.takeIf { it.isNotBlank() }
val keystorePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
val keyAliasEnv = System.getenv("ANDROID_KEY_ALIAS")
val keyPasswordEnv = System.getenv("ANDROID_KEY_PASSWORD")
val hasReleaseSigning = keystorePath != null &&
    !keystorePassword.isNullOrBlank() &&
    !keyAliasEnv.isNullOrBlank() &&
    !keyPasswordEnv.isNullOrBlank() &&
    file(keystorePath).isFile

android {
    namespace = "io.github.ruirun0916.folio"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.github.ruirun0916.folio"
        minSdk = 26
        targetSdk = 35
        versionCode = computedVersionCode
        versionName = computedVersionName
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(keystorePath!!)
                storePassword = keystorePassword
                keyAlias = keyAliasEnv
                keyPassword = keyPasswordEnv
                enableV1Signing = true
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
            isShrinkResources = false
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
            signingConfig = if (hasReleaseSigning) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
    }

    splits {
        abi {
            isEnable = splitAbisEnabled
            reset()
            include("arm64-v8a", "armeabi-v7a", "x86_64")
            isUniversalApk = true
        }
    }

    sourceSets {
        getByName("main") {
            assets.srcDir(generatedWebAssetsRoot)
            jniLibs.srcDir(generatedRustJniLibs)
        }
    }

    buildFeatures {
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    androidResources {
        // Keep already-compressed binaries mmap-friendly for AAssetManager while
        // compressing text/JS/CSS/HTML/bcmap assets tightly in the APK.
        noCompress += listOf("webp", "woff2", "bin", "png", "gz")
    }

    packaging {
        jniLibs {
            // Uncompressed page-aligned .so packaging for Android 15+ 16 KB page sizes
            useLegacyPackaging = false
        }
        resources {
            excludes += setOf(
                "META-INF/LICENSE*",
                "META-INF/NOTICE*",
                "META-INF/AL2.0",
                "META-INF/LGPL2.1"
            )
        }
    }
}

val syncFolioWebAssets by tasks.registering(Sync::class) {
    group = "folio"
    description = "Syncs upstream Folio web files and Android bridge into generated APK assets"
    into(generatedWebAssetsRoot.map { it.dir("web") })

    from(repoRoot) {
        include("index.html", "manifest.webmanifest")
        include("css/**", "js/**", "assets/**", "fonts/**", "icons/**", "vendor/**")
        exclude("sw.js", "desktop/**", "android/**", ".git/**")
    }

    from(rootProject.file("bridge")) {
        into("android-bridge")
    }
}

val buildRustNativeLibs by tasks.registering(Exec::class) {
    group = "folio"
    description = "Cross-compiles Rust native core (libfolio_android.so) for Android ABIs"
    onlyIf { !skipRustBuild }

    val buildScript = rootProject.file("scripts/build-rust.sh")
    val rustCargoToml = rootProject.file("rust/Cargo.toml")
    val rustCargoLock = rootProject.file("rust/Cargo.lock")
    val rustSrcDir = rootProject.file("rust/src")

    if (buildScript.isFile) {
        inputs.file(buildScript)
    }
    if (rustCargoToml.isFile) {
        inputs.file(rustCargoToml)
    }
    if (rustCargoLock.isFile) {
        inputs.file(rustCargoLock)
    }
    if (rustSrcDir.isDirectory) {
        inputs.dir(rustSrcDir)
    }
    inputs.property("folioRustProfile", rustProfile)
    inputs.property("folioAndroidAbis", rustAbis)
    outputs.dir(generatedRustJniLibs)

    workingDir = rootProject.projectDir
    environment("FOLIO_ANDROID_ABIS", rustAbis)
    environment("FOLIO_RUST_PROFILE", rustProfile)
    environment("FOLIO_RUST_OUT_DIR", generatedRustJniLibs.get().asFile.absolutePath)
    commandLine("bash", buildScript.absolutePath, rustProfile)
}

tasks.configureEach {
    if ((name.startsWith("merge") && name.endsWith("Assets")) ||
        (name.startsWith("generate") && name.endsWith("Assets")) ||
        name.startsWith("lintAnalyze") ||
        name.startsWith("generateLint")
    ) {
        dependsOn(syncFolioWebAssets)
    }
    if (!skipRustBuild && name.startsWith("merge") && name.endsWith("JniLibFolders")) {
        dependsOn(buildRustNativeLibs)
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.activity:activity-ktx:1.9.3")
    implementation("androidx.documentfile:documentfile:1.0.1")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
