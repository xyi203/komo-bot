import java.util.Properties
import javax.inject.Inject

plugins {
    id("com.android.application")
}

// 版本号跟 Komo 走，只在仓库根目录的 Cargo.toml 里写一次。
val komoVersion = rootDir.resolve("../../Cargo.toml").readLines()
    .dropWhile { it.trim() != "[workspace.package]" }
    .firstNotNullOf { Regex("""^version\s*=\s*"(.+)"""").find(it)?.groupValues?.get(1) }

// 自己的签名钥匙，写法见 README。没有就用本机的调试钥匙，换一台电脑编出来的包不能覆盖安装。
val signing = rootDir.resolve("signing.properties").takeIf { it.exists() }
    ?.let { file -> Properties().apply { file.inputStream().use(::load) } }

// 预先写进安装包的 Komo 地址，和 iPhone App 共用一个文件，写法见 README。
val komoAddress = rootDir.resolve("../address.xcconfig").takeIf { it.exists() }
    ?.let { file -> Properties().apply { file.inputStream().use(::load) }.getProperty("KOMO_ADDRESS") }
    .orEmpty().trim()

android {
    namespace = "dev.komo.android"
    compileSdk = 37
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "dev.komo.android"
        minSdk = 26
        targetSdk = 36
        versionName = komoVersion
        buildConfigField("String", "KOMO_ADDRESS", "\"$komoAddress\"")
        versionCode = komoVersion.substringBefore('-').split('.').fold(0) { sum, part -> sum * 1000 + part.toInt() }
    }

    signingConfigs {
        if (signing != null) create("own") {
            storeFile = rootDir.resolve(signing.getProperty("storeFile"))
            storePassword = signing.getProperty("storePassword")
            keyAlias = signing.getProperty("keyAlias")
            keyPassword = signing.getProperty("keyPassword")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            signingConfig = signingConfigs.getByName(if (signing != null) "own" else "debug")
        }
    }

    buildFeatures { buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

/** 用 Go 编出联网部分。源码和 iPhone App 共用，在 ../ios/tailnet。 */
abstract class BuildTailnet @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputFiles @get:PathSensitive(PathSensitivity.RELATIVE) abstract val sources: ConfigurableFileCollection
    @get:InputFile @get:PathSensitive(PathSensitivity.NONE) abstract val script: RegularFileProperty
    @get:Input abstract val abis: ListProperty<String>
    @get:Input abstract val minSdk: Property<Int>
    @get:Internal abstract val ndk: DirectoryProperty
    @get:OutputDirectory abstract val out: DirectoryProperty

    @TaskAction
    fun build() {
        exec.exec {
            commandLine(listOf(script.get().asFile.path) + abis.get())
            environment("ANDROID_NDK_HOME", ndk.get().asFile.path)
            environment("ANDROID_API", minSdk.get())
            environment("OUT", out.get().asFile.path)
        }
    }
}

androidComponents {
    onVariants { variant ->
        val name = variant.name.replaceFirstChar(Char::uppercase)
        val task = tasks.register<BuildTailnet>("buildTailnet$name") {
            sources.from(fileTree("../../ios/tailnet") { exclude("**/*_test.go", "testdata") })
            script = file("../scripts/build-tailnet.sh")
            // 模拟器多半是 x86_64。
            abis = if (variant.buildType == "release") listOf("arm64-v8a") else listOf("arm64-v8a", "x86_64")
            minSdk = variant.minSdk.apiLevel
            ndk = androidComponents.sdkComponents.ndkDirectory
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(task, BuildTailnet::out)
    }
}

dependencies {
    // 只为给网页视图设代理，系统自带的 WebView 接口里没有。
    implementation("androidx.webkit:webkit:1.18.0")
    // 各版本系统的状态栏、导航条和键盘边距，用同一套写法。
    implementation("androidx.core:core:1.20.0")
}
