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

    /** Parse only the exact names from `llvm-nm -D --defined-only -j`. */
    fun missingInitialExports(definedSymbols: String): List<String> {
        val exports = definedSymbols.lineSequence().toSet()
        return requiredInitialExports.filterNot(exports::contains)
    }
}
