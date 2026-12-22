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

    data class InitialExports(val missingTextEntries: List<String>, val hasNativeActivityEntry: Boolean)

    private val posixSymbol = Regex("""^(\S+)\s+([A-Za-z?])(?:\s+[0-9A-Fa-f]+){1,2}$""")

    /** Inspect the exact defined, external dynamic symbols of the reused library. */
    fun inspectInitialExports(definedSymbols: String): InitialExports {
        val exportKinds = definedSymbols.lineSequence().map(String::trim).filter(String::isNotEmpty)
            .map { row ->
                val fields = requireNotNull(posixSymbol.matchEntire(row)) { "Malformed POSIX dynamic symbol row" }
                fields.groupValues[1] to fields.groupValues[2]
            }.groupBy({ it.first }, { it.second })
        return InitialExports(
            missingTextEntries = requiredInitialExports.filter { exportKinds[it] != listOf("T") },
            hasNativeActivityEntry = "ANativeActivity_onCreate" in exportKinds,
        )
    }
}
