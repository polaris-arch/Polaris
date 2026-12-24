import com.android.build.api.dsl.ApplicationExtension
import com.android.build.api.variant.ApplicationAndroidComponentsExtension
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
            // The two profiles must never share a staged library. Old CLI copies
            // below src/main/jniLibs are outside the packaging inputs.
            sourceSets.getByName("main").jniLibs.directories.clear()
            for (profile in listOf("debug", "release")) {
                val nativeLibraries = layout.buildDirectory.dir("generated/polarisJni/$profile").get().asFile
                sourceSets.getByName(profile).jniLibs.directories.add(nativeLibraries.path)
            }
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
            val android = extensions.getByType(ApplicationExtension::class.java)
            val components = extensions.getByType(ApplicationAndroidComponentsExtension::class.java)
            val platform = android.defaultConfig.minSdk ?: throw GradleException("Android minSdk is missing")
            val cargoWorkspace = projectDir.resolve(config.rootDirRel).canonicalFile.parentFile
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
                    val variantOutput = AndroidProductLibrary.output(targetName, targetArch)
                        ?: throw GradleException("Android Rust target $targetName does not produce flavor $targetArch")
                    val targetArchCapitalized = targetArch.replaceFirstChar { it.uppercase() }
                    val targetBuildTask = project.tasks.maybeCreate(
                        "rustBuild$targetArchCapitalized$profileCapitalized",
                        BuildTask::class.java
                    ).apply {
                        group = TASK_GROUP
                        description = "Build dynamic library in $profile mode for $targetArch"
                        workspace = cargoWorkspace
                        ndkDirectory.set(components.sdkComponents.ndkDirectory)
                        output = variantOutput
                        minSdk = platform
                        release = profile == "release"
                        stage = layout.buildDirectory.dir(variantOutput.stagedJniDirectory(profile)).get().asFile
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
