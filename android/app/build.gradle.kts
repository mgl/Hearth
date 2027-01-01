import javax.inject.Inject
import org.gradle.process.ExecOperations

plugins {
    alias(libs.plugins.android)
    alias(libs.plugins.compose)
}

/** Runs scripts/build-android.sh, which leaves it to cargo to see what changed. */
@DisableCachingByDefault
abstract class Rust : DefaultTask() {
    @get:Input abstract val words: ListProperty<String>
    @get:Input abstract val ndk: Property<String>
    @get:Internal abstract val repo: DirectoryProperty
    @get:OutputDirectory abstract val out: DirectoryProperty
    @get:Inject abstract val exec: ExecOperations

    init {
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun run() {
        exec.exec {
            workingDir(repo)
            environment("HEARTH_NDK", ndk.get())
            commandLine("scripts/build-android.sh", words.get().first(), out.get().asFile.path)
            args(words.get().drop(1))
        }
    }
}

val workspace = rootDir.parentFile
val versionInCargo =
    Regex("""\[workspace\.package]\s+version = "([^"]+)"""")
        .find(providers.fileContents(layout.settingsDirectory.file("../Cargo.toml")).asText.get())!!
        .groupValues[1]

// arm64-v8a for phones; add x86_64 for an emulator on a computer:
// ./gradlew assembleRelease -Phearth.abis=arm64-v8a,x86_64
val abis = providers.gradleProperty("hearth.abis").getOrElse("arm64-v8a").split(",")

android {
    namespace = "app.hearth"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = "app.hearth.android"
        minSdk = 29
        targetSdk = 37
        versionCode = 1
        versionName = versionInCargo
        // the libraries we use come for more phones than the core
        ndk.abiFilters += abis
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard.pro")
            // a prototype: the key of the machine that builds it, until the
            // project has one to release with
            signingConfig = signingConfigs["debug"]
        }
    }

    // the user can choose another language than that of the phone
    androidResources.generateLocaleConfig = true
    buildFeatures.compose = true
    packaging.resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"

    testOptions.unitTests {
        isIncludeAndroidResources = true
        all {
            // the core and the relay, built for this computer
            val built = workspace.resolve("target/debug")
            it.inputs.files(listOf("libhearth_mobile.so", "libhearth_mobile.dylib", "examples/desk").map(built::resolve))
            it.systemProperty("jna.library.path", built.path)
            it.systemProperty("hearth.desk", built.resolve("examples/desk").path)
            it.systemProperty("hearth.screenshots", layout.buildDirectory.dir("screenshots").get().asFile.path)
            it.systemProperty("robolectric.graphicsMode", "NATIVE")
            it.testLogging.exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
        }
    }
}

val bindings = tasks.register<Rust>("rustBindings") {
    words = listOf("bindings")
}
val libraries = tasks.register<Rust>("rustLibraries") {
    words = listOf("libraries") + abis
}
tasks.withType<Rust>().configureEach {
    ndk = android.ndkVersion
    repo = workspace
}

androidComponents.onVariants { variant ->
    variant.sources.kotlin!!.addGeneratedSourceDirectory(bindings, Rust::out)
    variant.sources.jniLibs!!.addGeneratedSourceDirectory(libraries, Rust::out)
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.activity)
    implementation(libs.camera)
    implementation(libs.camera.lifecycle)
    implementation(libs.camera.view)
    implementation(libs.coroutines)
    implementation(variantOf(libs.jna) { artifactType("aar") })
    implementation(libs.lifecycle)
    implementation(libs.material3)
    implementation(libs.unifiedpush)
    implementation(libs.unifiedpush.fcm)
    implementation(libs.zxing)
    debugImplementation(libs.ui.test.manifest)

    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.jna)
    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    testImplementation(libs.ui.test)
}
