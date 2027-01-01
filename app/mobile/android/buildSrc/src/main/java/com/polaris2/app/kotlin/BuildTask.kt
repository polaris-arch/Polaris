import groovy.json.JsonSlurper
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import javax.inject.Inject

private fun hostToolchain(ndk: File): File =
    File(ndk, "toolchains/llvm/prebuilt").listFiles()
        ?.filter { it.isDirectory }?.singleOrNull()
        ?: throw GradleException("Pinned Android NDK must contain one host toolchain")

private fun windowsHost() = System.getProperty("os.name").startsWith("Windows")

fun ndkTool(ndk: File, name: String): File {
    val executable = if (windowsHost()) "$name.exe" else name
    return File(hostToolchain(ndk), "bin/$executable")
}

internal abstract class BuildTask : DefaultTask() {
    @get:Inject
    abstract val execOperations: ExecOperations

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    private val moduleDir = project.projectDir
    private val buildEnvironment = project.providers
    @get:InputFile
    val productManifest: File get() = File(moduleDir, "src/main/AndroidManifest.xml")

    @get:Internal
    lateinit var workspace: File

    @get:Internal
    lateinit var stage: File

    @get:Internal
    lateinit var output: AndroidProductLibrary.Output

    @get:Input
    var minSdk: Int = 0

    @get:Input
    var release: Boolean = false

    @TaskAction
    fun assemble() {
        try {
            productManifest.inputStream().use(AndroidProductManifest::requireNativeLauncher)
        } catch (failure: Exception) {
            throw GradleException("Android product launcher does not load the current Rust library", failure)
        }

        val ndk = ndkDirectory.get().asFile.canonicalFile
        val ndkEnvironment = listOf("ANDROID_NDK_HOME", "NDK_HOME", "ANDROID_NDK_ROOT")
        for (key in ndkEnvironment) {
            val requested = buildEnvironment.environmentVariable(key).orNull?.takeIf(String::isNotBlank)?.let(::File)
            if (requested != null && requested.canonicalFile != ndk) {
                throw GradleException("$key conflicts with the pinned Gradle Android NDK")
            }
        }
        val target = output.rustTarget
        val envTarget = target.replace('-', '_')
        val linker = crossCompiler(ndk, "clang")
        val clang = ndkTool(ndk, "clang")
        val clangxx = ndkTool(ndk, "clang++")
        val apiTarget = "--target=${output.linkerTriple}$minSdk"
        val ar = ndkTool(ndk, "llvm-ar")
        val cxx = File(hostToolchain(ndk), "sysroot/usr/lib/${output.ndkTriple}/libc++_shared.so")
        if (!(listOf(linker, clang, clangxx, ar, cxx).all(File::isFile))) {
            throw GradleException("Pinned Android NDK is incomplete for $target")
        }

        val messages = File(temporaryDir, "cargo-artifacts.jsonl")
        messages.outputStream().use { log ->
            execOperations.exec {
                workingDir(workspace)
                commandLine("cargo", "build", "--locked", "--package", "polaris", "--lib",
                    "--target", target, "--message-format=json-render-diagnostics")
                if (release) {
                    args("--release")
                } else {
                    // Keep the generated Slint view small without optimizing the app runtime.
                    // Android already strips DWARF when linking the native library.
                    val surface = "profile.dev.package.polaris-slint-desktop-surface"
                    args(
                        "--config", "$surface.opt-level=1",
                        "--config", "$surface.debug=0",
                        "--config", "$surface.codegen-units=128",
                    )
                }
                if (buildEnvironment.environmentVariable("POLARIS_ANDROID_CARGO_NO_DEFAULT_FEATURES").orNull == "1") {
                    args("--no-default-features")
                }
                buildEnvironment.environmentVariable("POLARIS_ANDROID_CARGO_FEATURES").orNull?.let {
                    args("--features", it)
                }
                buildEnvironment.environmentVariable("POLARIS_ANDROID_CARGO_ARGS").orNull?.let {
                    val extra = JsonSlurper().parseText(it) as? List<*>
                        ?: throw GradleException("Extra Cargo arguments must be a JSON array")
                    if (extra.any { value -> value !is String }) {
                        throw GradleException("Extra Cargo arguments must be strings")
                    }
                    args(extra)
                }
                environment("CARGO_TARGET_${envTarget.uppercase()}_LINKER", linker)
                // Use the same compiler paths as the NDK toolchain. Passing its
                // API wrappers here makes CMake discard the toolchain on reconfigure.
                environment("CC_$envTarget", clang)
                environment("CXX_$envTarget", clangxx)
                for (key in listOf("CFLAGS_$envTarget", "CXXFLAGS_$envTarget")) {
                    val flags = buildEnvironment.environmentVariable(key).orNull.orEmpty()
                    environment(key, "$flags $apiTarget".trim())
                }
                environment("AR_$envTarget", ar)
                ndkEnvironment.forEach { environment(it, ndk) }
                environment("ANDROID_NDK", ndk) // skia-bindings reads this name directly.
                val bindgenKey = "BINDGEN_EXTRA_CLANG_ARGS_$envTarget"
                environment(bindgenKey, buildEnvironment.environmentVariable(bindgenKey).getOrElse("--target=$target$minSdk"))
                standardOutput = log
            }.assertNormalExitValue()
        }

        val library = cargoLibrary(messages)
        requireNativeProductLibrary(ndk, library)
        stage.mkdirs()
        install(library, AndroidProductLibrary.FILE_NAME)
        install(cxx, cxx.name)
    }

    private fun crossCompiler(ndk: File, name: String): File {
        val launcher = "${output.linkerTriple}$minSdk-$name"
        val executable = if (windowsHost()) "$launcher.cmd" else launcher
        return File(hostToolchain(ndk), "bin/$executable")
    }

    private fun cargoLibrary(messages: File): File {
        val parser = JsonSlurper()
        val libraries = messages.useLines { lines ->
            lines.mapNotNull { line ->
                if (!line.startsWith('{')) return@mapNotNull null
                val message = parser.parseText(line) as? Map<*, *> ?: return@mapNotNull null
                if (message["reason"] != "compiler-artifact") return@mapNotNull null
                val target = message["target"] as? Map<*, *> ?: return@mapNotNull null
                if (target["name"] != "polaris_lib") return@mapNotNull null
                (message["filenames"] as? List<*>)?.filterIsInstance<String>()
                    ?.map(::File)?.singleOrNull { it.name == AndroidProductLibrary.FILE_NAME }
            }.toList()
        }
        return libraries.distinct().singleOrNull()?.takeIf(File::isFile)
            ?: throw GradleException("Cargo did not publish one Android product library for ${output.rustTarget}")
    }

    private fun install(source: File, name: String) {
        val target = File(stage, name).toPath()
        val temporary = Files.createTempFile(target.parent, ".$name.", ".tmp")
        try {
            Files.copy(source.toPath(), temporary, REPLACE_EXISTING)
            try {
                Files.move(temporary, target, ATOMIC_MOVE, REPLACE_EXISTING)
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(temporary, target, REPLACE_EXISTING)
            }
        } finally {
            Files.deleteIfExists(temporary)
        }
    }

    private fun requireNativeProductLibrary(ndk: File, library: File) {
        val symbols = ByteArrayOutputStream()
        execOperations.exec {
            commandLine(ndkTool(ndk, "llvm-nm"), "-D", "--defined-only", "--extern-only", "--format=posix", library)
            standardOutput = symbols
        }.assertNormalExitValue()
        val missing = try {
            AndroidProductLibrary.missingNativeExports(symbols.toString())
        } catch (failure: IllegalArgumentException) {
            throw GradleException("Android Rust library $library has unreadable dynamic symbols", failure)
        }
        if (missing.isNotEmpty()) {
            throw GradleException("Android Rust library $library is missing defined JNI text entries: ${missing.joinToString()}")
        }
    }
}
