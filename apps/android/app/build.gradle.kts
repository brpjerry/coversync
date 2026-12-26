import java.io.File
import java.util.Properties
import javax.inject.Inject
import org.gradle.process.ExecOperations

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.compose.compiler)
    alias(libs.plugins.kotlin.serialization)
}

val repository: File = rootDir.parentFile.parentFile

// The version is the workspace's: 1.2.3 has the code 10203.
val version = Regex("""(?m)^version = "(\d+)\.(\d+)\.(\d+)"""")
    .find(providers.fileContents(layout.projectDirectory.file("../../../Cargo.toml")).asText.get())
    ?.destructured ?: error("no version in the root Cargo.toml")

// Release signing is opt-in: from keystore.properties, which git ignores, or
// RELEASE_* variables in CI. Without either the release APK stays unsigned.
val keystoreProperties = Properties().apply {
    val file = rootProject.file("keystore.properties")
    if (file.exists()) file.inputStream().use(::load)
}

fun signingSecret(property: String, environment: String): String? =
    (keystoreProperties.getProperty(property) ?: System.getenv(environment))?.takeIf { it.isNotBlank() }

val releaseKeystore = signingSecret("storeFile", "RELEASE_STORE_FILE")
    ?.let { path -> File(path).takeIf(File::isAbsolute) ?: rootProject.file(path) }

android {
    namespace = "io.github.brpjerry.coversync"
    compileSdk { version = release(37) { minorApiLevel = 1 } }

    defaultConfig {
        applicationId = "io.github.brpjerry.coversync"
        // "All files access" starts with Android 11.
        minSdk = 30
        // From 37 on, reaching a server on the local network takes a
        // permission (ACCESS_LOCAL_NETWORK).
        targetSdk = 36
        versionCode = version.let { (major, minor, patch) ->
            major.toInt() * 10_000 + minor.toInt() * 100 + patch.toInt()
        }
        versionName = version.toList().joinToString(".")
    }

    signingConfigs {
        if (releaseKeystore != null) {
            create("release") {
                storeFile = releaseKeystore
                storePassword = signingSecret("storePassword", "RELEASE_STORE_PASSWORD")
                keyAlias = signingSecret("keyAlias", "RELEASE_KEY_ALIAS")
                keyPassword = signingSecret("keyPassword", "RELEASE_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        getByName("debug") {
            // Beside the signed app, with a pairing and a folder of its own.
            applicationIdSuffix = ".debug"
            // The emulator's, too.
            ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
        }
        getByName("release") {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.findByName("release")
            ndk { abiFilters += "arm64-v8a" }
        }
    }

    buildFeatures {
        buildConfig = true
        compose = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    jvmToolchain(17)
}

/** crates/coversync-ffi: the libraries and their Kotlin side. */
abstract class BuildRust @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val sources: ConfigurableFileCollection

    @get:Internal
    abstract val script: RegularFileProperty

    @get:Internal
    abstract val sdk: DirectoryProperty

    @get:Input
    abstract val abis: ListProperty<String>

    @get:OutputDirectory
    abstract val jniLibs: DirectoryProperty

    @get:OutputDirectory
    abstract val kotlin: DirectoryProperty

    @TaskAction
    fun build() {
        exec.exec {
            // Gradle may know it from local.properties only.
            environment("ANDROID_HOME", sdk.get().asFile.path)
            commandLine(
                listOf(script, jniLibs, kotlin).map { it.get().asFile.path } + abis.get(),
            )
        }
    }
}

androidComponents {
    onVariants { variant ->
        val name = variant.name.replaceFirstChar(Char::uppercase)
        val rust = tasks.register<BuildRust>("buildRust$name") {
            script = rootProject.file("build-rust.sh")
            sdk = sdkComponents.sdkDirectory
            sources.from(
                rootProject.file("build-rust.sh"),
                repository.resolve("Cargo.toml"),
                repository.resolve("Cargo.lock"),
                listOf("ffi", "proxy", "replica", "protocol").map { fileTree(repository.resolve("crates/coversync-$it")) },
            )
            abis = if (variant.buildType == "release") listOf("arm64-v8a") else listOf("arm64-v8a", "x86_64")
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(rust, BuildRust::jniLibs)
        variant.sources.kotlin?.addGeneratedSourceDirectory(rust, BuildRust::kotlin)
    }
}

// The verifier's Kotlin half has to be the version its crate was made with.
val verifier = Regex("""name = "rustls-platform-verifier-android"\nversion = "([^"]+)"""")
    .find(providers.fileContents(layout.projectDirectory.file("../../../Cargo.lock")).asText.get())
    ?.groupValues?.get(1) ?: error("no rustls-platform-verifier-android in Cargo.lock")

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.work.runtime)
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.kotlinx.coroutines.guava)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.okhttp)
    implementation(libs.coil.compose)
    implementation(libs.androidx.media3.exoplayer)
    implementation(libs.androidx.media3.session)
    implementation(libs.androidx.media3.datasource.okhttp)
    implementation(libs.jna) { artifact { type = "aar" } }
    implementation(libs.rustls.platform.verifier) { version { strictly(verifier) } }
    implementation(libs.zxing.embedded)
    testImplementation(libs.junit)
    testImplementation(libs.icu4j)
}
