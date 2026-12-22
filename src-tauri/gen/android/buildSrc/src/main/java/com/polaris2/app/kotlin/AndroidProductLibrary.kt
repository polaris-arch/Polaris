/** The one Cargo cdylib installed by the current Android :app Gradle graph. */
internal object AndroidProductLibrary {
    const val FILE_NAME = "libpolaris_lib.so"

    data class Output(val target: String, val flavor: String, val abi: String) {
        val stagedJniPath: String get() = "src/main/jniLibs/$abi/$FILE_NAME"
    }

    // An ABI-filter list selects Universal packaging, not a Rust output's identity.
    val outputs = listOf(
        Output("aarch64", "arm64", "arm64-v8a"),
        Output("armv7", "arm", "armeabi-v7a"),
        Output("i686", "x86", "x86"),
        Output("x86_64", "x86_64", "x86_64"),
    )

    fun output(target: String, flavor: String): Output? =
        outputs.singleOrNull { it.target == target && it.flavor == flavor }

    // The CLI marker is not an Activity entry. The generated WryActivity
    // attaches through Rust.onCreate, then its process observer calls the
    // Tao (product startup) and Wry (webview startup) entry points in order.
    // Application still runs the two bootstrap JNI calls before any Activity.
    private val requiredInitialExports = listOf(
        "Java_app_tauri_plugin_PluginManager_handlePluginResponse",
        "Java_com_polaris2_app_Rust_onCreate",
        "Java_com_polaris2_app_Rust_onFirstActivityCreate",
        "Java_com_polaris2_app_Rust_onFirstActivityCreateWry",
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
