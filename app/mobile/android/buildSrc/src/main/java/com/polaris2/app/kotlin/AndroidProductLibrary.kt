/** The one Cargo cdylib installed by the current Android :app Gradle graph. */
internal object AndroidProductLibrary {
    const val FILE_NAME = "libpolaris_lib.so"

    data class Output(
        val target: String,
        val flavor: String,
        val abi: String,
        val rustTarget: String,
        val ndkTriple: String = rustTarget,
        val linkerTriple: String = rustTarget,
    ) {
        fun stagedJniDirectory(profile: String) = "generated/polarisJni/$profile/$abi"
    }

    // An ABI-filter list selects Universal packaging, not a Rust output's identity.
    val outputs = listOf(
        Output("aarch64", "arm64", "arm64-v8a", "aarch64-linux-android"),
        Output("armv7", "arm", "armeabi-v7a", "armv7-linux-androideabi",
            ndkTriple = "arm-linux-androideabi", linkerTriple = "armv7a-linux-androideabi"),
        Output("i686", "x86", "x86", "i686-linux-android"),
        Output("x86_64", "x86_64", "x86_64", "x86_64-linux-android"),
    )

    fun output(target: String, flavor: String): Output? =
        outputs.singleOrNull { it.target == target && it.flavor == flavor }

    private val requiredNativeExports = listOf(
        "ANativeActivity_onCreate",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeChanged",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeBack",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeAccessibilityCurrent",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeAccessibilityAction",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeLastWindowClosed",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeWindowCommandResult",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeLifecycleChannelData",
        "Java_com_polaris2_app_PolarisNativeActivity_nativeOptionalAlertsEnabled",
        "Java_com_polaris2_app_PolarisTls_initPlatformVerifier",
    )

    data class NativeExports(val missingTextEntries: List<String>, val legacyActivityEntries: List<String>)

    private val posixSymbol = Regex("""^(\S+)\s+([A-Za-z?])(?:\s+[0-9A-Fa-f]+){1,2}$""")

    /** Inspect the exact defined, external dynamic symbols of the reused library. */
    fun inspectNativeExports(definedSymbols: String): NativeExports {
        val exportKinds = definedSymbols.lineSequence().map(String::trim).filter(String::isNotEmpty)
            .map { row ->
                val fields = requireNotNull(posixSymbol.matchEntire(row)) { "Malformed POSIX dynamic symbol row" }
                fields.groupValues[1] to fields.groupValues[2]
            }.groupBy({ it.first }, { it.second })
        return NativeExports(
            missingTextEntries = requiredNativeExports.filter { exportKinds[it] != listOf("T") },
            legacyActivityEntries = exportKinds.keys.filter {
                it.startsWith("Java_com_polaris2_app_Rust_on") || it.startsWith("Java_app_tauri_")
            },
        )
    }
}
