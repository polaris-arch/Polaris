/** The one Cargo cdylib installed by the current Android :app Gradle graph. */
internal object AndroidProductLibrary {
    const val FILE_NAME = "libpolaris_lib.so"

    fun stagedJniPath(abi: String): String = "src/main/jniLibs/$abi/$FILE_NAME"

    // Exact defined dynamic symbols from the same staged file. The current Tauri
    // host still requires its original marker; Application runs both JNI calls
    // before any Activity. A new host's entry must not satisfy this old path.
    private val requiredInitialExports = listOf(
        "Java_app_tauri_plugin_PluginManager_handlePluginResponse",
        "Java_com_polaris2_app_PolarisTls_initPlatformVerifier",
        "Java_com_polaris2_app_AndroidUiProcessBootstrap_registerConfigRoot",
    )

    data class InitialExports(val missing: List<String>, val hasNativeActivityEntry: Boolean)

    /** Parse only the exact defined dynamic names from the existing library scan. */
    fun inspectInitialExports(definedSymbols: String): InitialExports {
        val exports = definedSymbols.lineSequence().toSet()
        return InitialExports(
            missing = requiredInitialExports.filterNot(exports::contains),
            hasNativeActivityEntry = "ANativeActivity_onCreate" in exports,
        )
    }
}
