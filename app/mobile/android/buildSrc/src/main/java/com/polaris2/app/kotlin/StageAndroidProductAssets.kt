import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.FileSystemOperations
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFiles
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import javax.inject.Inject

/** Publish the checked-in rule and legal assets at the existing APK paths. */
abstract class StageAndroidProductAssets : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val rules: DirectoryProperty

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.NAME_ONLY)
    abstract val licenses: ConfigurableFileCollection

    @get:OutputDirectory
    abstract val assets: DirectoryProperty

    @get:Inject
    abstract val fileSystem: FileSystemOperations

    @TaskAction
    fun stage() {
        val ruleFiles = rules.asFile.get().listFiles { file -> file.extension == "srs" && file.isFile }
            ?.toList().orEmpty()
        val licenseFiles = licenses.files
        if (ruleFiles.isEmpty()) throw GradleException("Android product rule input is empty")
        for (file in ruleFiles + licenseFiles) {
            if (!file.isFile || file.length() == 0L) {
                throw GradleException("Missing or empty Android product asset: ${file.path}")
            }
        }
        fileSystem.sync {
            into(assets)
            from(licenseFiles) { into("_up_") }
            from(ruleFiles) { into("_up_/resources/data") }
        }
    }
}
