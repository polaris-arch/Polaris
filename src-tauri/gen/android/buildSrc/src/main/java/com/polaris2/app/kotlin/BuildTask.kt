import java.io.File
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.logging.LogLevel
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import javax.inject.Inject

abstract class BuildTask : DefaultTask() {
    // Gradle 9 removed Project.exec; the Tauri 2.13 template injects ExecOperations the same way.
    @get:Inject
    abstract val execOperations: ExecOperations

    private val moduleDir = project.projectDir
    private val tauriCli = project.providers.environmentVariable("POLARIS_TAURI_CLI")

    @Input
    var rootDirRel: String? = null
    @Input
    var target: String? = null
    @Input
    var release: Boolean? = null

    @TaskAction
    fun assemble() {
        val rootDirRel = rootDirRel ?: throw GradleException("rootDirRel cannot be null")
        val target = target ?: throw GradleException("target cannot be null")
        val release = release ?: throw GradleException("release cannot be null")
        val tauriDir = File(moduleDir, rootDirRel).canonicalFile
        val launcher = tauriCli.orNull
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
    }
}
