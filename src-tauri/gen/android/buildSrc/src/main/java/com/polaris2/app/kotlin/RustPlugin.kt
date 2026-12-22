import com.android.build.api.dsl.ApplicationExtension
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.Plugin
import org.gradle.api.Project
import org.gradle.kotlin.dsl.configure
import org.gradle.kotlin.dsl.get

const val TASK_GROUP = "rust"

open class Config {
    lateinit var rootDirRel: String
}

open class RustPlugin : Plugin<Project> {
    private lateinit var config: Config

    override fun apply(project: Project) = with(project) {
        config = extensions.create("rust", Config::class.java)

        val outputs = AndroidProductLibrary.outputs
        val abiList = (findProperty("abiList") as? String)?.split(',') ?: outputs.map { it.abi }
        val archList = (findProperty("archList") as? String)?.split(',') ?: outputs.map { it.flavor }
        val targetsList = (findProperty("targetList") as? String)?.split(',') ?: outputs.map { it.target }

        extensions.configure<ApplicationExtension> {
            @Suppress("UnstableApiUsage")
            flavorDimensions.add("abi")
            productFlavors {
                create("universal") {
                    dimension = "abi"
                    ndk {
                        abiFilters += abiList
                    }
                }
                outputs.forEach { output ->
                    create(output.flavor) {
                        dimension = "abi"
                        ndk {
                            abiFilters.add(output.abi)
                        }
                    }
                }
            }
        }

        afterEvaluate {
            val initialTarget = providers.environmentVariable("POLARIS_TAURI_INITIAL_TARGET").orNull
            for (profile in listOf("debug", "release")) {
                val profileCapitalized = profile.replaceFirstChar { it.uppercase() }
                val buildTask = tasks.maybeCreate(
                    "rustBuildUniversal$profileCapitalized",
                    DefaultTask::class.java
                ).apply {
                    group = TASK_GROUP
                    description = "Build dynamic library in $profile mode for all targets"
                }

                tasks["mergeUniversal${profileCapitalized}JniLibFolders"].dependsOn(buildTask)

                for (targetPair in targetsList.withIndex()) {
                    val targetName = targetPair.value
                    val targetArch = archList.getOrNull(targetPair.index)
                        ?: throw GradleException("Android Rust target $targetName has no flavor")
                    val output = AndroidProductLibrary.output(targetName, targetArch)
                        ?: throw GradleException("Android Rust target $targetName does not produce flavor $targetArch")
                    val targetArchCapitalized = targetArch.replaceFirstChar { it.uppercase() }
                    val targetBuildTask = project.tasks.maybeCreate(
                        "rustBuild$targetArchCapitalized$profileCapitalized",
                        BuildTask::class.java
                    ).apply {
                        group = TASK_GROUP
                        description = "Build dynamic library in $profile mode for $targetArch"
                        rootDirRel = config.rootDirRel
                        target = targetName
                        release = profile == "release"
                        if (initialTarget == "$targetName:$profile") {
                            initialLibrary = project.file(output.stagedJniPath)
                        }
                    }

                    buildTask.dependsOn(targetBuildTask)
                    tasks["merge$targetArchCapitalized${profileCapitalized}JniLibFolders"].dependsOn(
                        targetBuildTask
                    )
                }
            }
        }
    }
}
