import java.io.ByteArrayOutputStream
import java.io.File
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.logging.LogLevel
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.Optional
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import javax.inject.Inject

fun ndkTool(ndk: File, name: String): File {
    val host = File(ndk, "toolchains/llvm/prebuilt").listFiles()
        ?.filter { it.isDirectory }?.singleOrNull()
        ?: throw GradleException("Pinned Android NDK must contain one host toolchain")
    val executable = if (System.getProperty("os.name").startsWith("Windows")) "$name.exe" else name
    return File(host, "bin/$executable")
}

abstract class BuildTask : DefaultTask() {
    // Gradle 9 removed Project.exec; the Tauri 2.13 template injects ExecOperations the same way.
    @get:Inject
    abstract val execOperations: ExecOperations

    private val moduleDir = project.projectDir
    private val tauriCli = project.providers.environmentVariable("POLARIS_TAURI_CLI")
    private val ndkHome = project.providers.environmentVariable("NDK_HOME")

    @get:InputFile
    val productManifest: File get() = File(moduleDir, "src/main/AndroidManifest.xml")

    @get:Input
    lateinit var stagedLibraryPath: String

    @get:Input
    var reuseInitialLibrary: Boolean = false

    // The CLI stages later ABIs inside this task, not before Gradle input validation.
    @get:Optional
    @get:InputFile
    val initialLibrary: File?
        get() = if (reuseInitialLibrary) File(moduleDir, stagedLibraryPath) else null

    @Input
    var rootDirRel: String? = null
    @Input
    var target: String? = null
    @Input
    var release: Boolean? = null

    @TaskAction
    fun assemble() {
        try {
            productManifest.inputStream().use(AndroidProductManifest::requireLegacyLauncher)
        } catch (failure: Exception) {
            throw GradleException("Android product launcher cannot use the current Rust build task: ${failure.message}", failure)
        }
        val rootDirRel = rootDirRel ?: throw GradleException("rootDirRel cannot be null")
        val target = target ?: throw GradleException("target cannot be null")
        val release = release ?: throw GradleException("release cannot be null")
        val tauriDir = File(moduleDir, rootDirRel).canonicalFile
        val launcher = tauriCli.orNull
        // The outer build has already staged this ABI; do not link it again.
        initialLibrary?.let { library ->
            requireLegacyProductLibrary(library)
            return
        }
        val command = if (launcher != null) {
            listOf(launcher)
        } else {
            val cli = File(tauriDir, "../ui/node_modules/@tauri-apps/cli/tauri.js").canonicalFile
            if (!cli.isFile) {
                throw GradleException("Tauri CLI is missing at $cli; use scripts/build-android-apk.mjs or install the IDE CLI")
            }
            listOf("node", cli.absolutePath)
        }

        execOperations.exec {
            workingDir(tauriDir)
            commandLine(command + listOf("android", "android-studio-script"))
            if (logger.isEnabled(LogLevel.DEBUG)) {
                args("-vv")
            } else if (logger.isEnabled(LogLevel.INFO)) {
                args("-v")
            }
            if (release) {
                args("--release")
            }
            args(listOf("--target", target))
        }.assertNormalExitValue()
        // Tauri CLI 2.13.0's pinned cargo-mobile2 stages this exact ABI before
        // android-studio-script returns success. Never check a leftover file on CLI failure.
        requireLegacyProductLibrary(File(moduleDir, stagedLibraryPath))
    }

    private fun requireLegacyProductLibrary(library: File) {
        if (!library.isFile) {
            throw GradleException("Android staged Rust library is missing at $library")
        }
        val symbols = ByteArrayOutputStream()
        execOperations.exec {
            commandLine(ndkTool(File(ndkHome.get()), "llvm-nm"), "-D", "--defined-only", "--extern-only", "--format=posix", library)
            standardOutput = symbols
        }.assertNormalExitValue()
        val exports = try {
            AndroidProductLibrary.inspectLegacyExports(symbols.toString())
        } catch (failure: IllegalArgumentException) {
            throw GradleException("Android Rust library $library has unreadable dynamic symbols", failure)
        }
        if (exports.missingTextEntries.isNotEmpty()) {
            throw GradleException("Android Rust library $library is missing defined JNI text entries: ${exports.missingTextEntries.joinToString()}")
        }
        if (exports.hasNativeActivityEntry) {
            throw GradleException("Android Rust library $library exports ANativeActivity_onCreate while the official host is still Tauri")
        }
    }
}
