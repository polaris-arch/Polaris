import java.io.InputStream
import javax.xml.XMLConstants
import javax.xml.parsers.DocumentBuilderFactory
import org.w3c.dom.Element

/** Build input guard, not a merged APK or NativeActivity acceptance check. */
internal object AndroidProductManifest {
    private const val ANDROID = "http://schemas.android.com/apk/res/android"
    private const val MAIN = "android.intent.action.MAIN"
    private val launcherCategories = setOf(
        "android.intent.category.LAUNCHER",
        "android.intent.category.LEANBACK_LAUNCHER",
    )
    /** The retained launcher component must resolve to the single product NativeActivity. */
    fun requireNativeLauncher(input: InputStream) {
        val factory = DocumentBuilderFactory.newInstance().apply {
            isNamespaceAware = true
            setFeature("http://apache.org/xml/features/disallow-doctype-decl", true)
            setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "")
            setAttribute(XMLConstants.ACCESS_EXTERNAL_SCHEMA, "")
        }
        val manifest = factory.newDocumentBuilder().parse(input).documentElement
        require(manifest.tagName == "manifest") { "Missing Android manifest root" }
        val app = requireNotNull(manifest.children("application").singleOrNull()) {
            "Android product manifest must declare one application"
        }
        val activities = app.children("activity")
        val main = requireNotNull(activities.singleOrNull { it.android("name") == ".PolarisNativeActivity" }) {
            "Android product manifest must declare one .PolarisNativeActivity"
        }
        require(main.android("exported") == "false" && main.android("launchMode") == "singleTask") {
            "Only the installed launcher alias may publicly launch PolarisNativeActivity"
        }
        val aliases = app.children("activity-alias")
        val alias = requireNotNull(aliases.singleOrNull()) { "The product needs one installed launcher alias" }
        require(alias.android("name") == ".MainActivity" && alias.android("targetActivity") == ".PolarisNativeActivity" &&
            alias.android("exported") == "true") {
            "The installed .MainActivity component must point to the product NativeActivity"
        }
        val expected = AndroidProductLibrary.FILE_NAME.removePrefix("lib").removeSuffix(".so")
        for (entry in listOf(main, alias)) {
            val metadata = entry.children("meta-data")
            val nativeLibrary = metadata.singleOrNull { it.android("name") == "android.app.lib_name" }
            require(nativeLibrary?.android("value") == expected &&
                metadata.none { it.android("name") == "android.app.func_name" }) {
                "${entry.android("name")} must load $expected through ANativeActivity_onCreate"
            }
        }
        val launchers = (activities + alias).flatMap { activity ->
            activity.children("intent-filter").mapNotNull { filter ->
                val categories = filter.children("category").map { it.android("name") }
                val actions = filter.children("action").map { it.android("name") }
                if (MAIN in actions && categories.any { it in launcherCategories })
                    Triple(activity, actions, categories)
                else null
            }
        }
        val launcher = launchers.singleOrNull()
        require(launcher != null && launcher.first === alias && launcher.second == listOf(MAIN) &&
            launcher.third.size == launcherCategories.size && launcher.third.toSet() == launcherCategories
        ) {
            "Android product must launch handset and TV through the same .MainActivity"
        }
    }

    private fun Element.android(name: String): String = getAttributeNS(ANDROID, name)

    private fun Element.children(tag: String): List<Element> =
        (0 until childNodes.length).mapNotNull {
            (childNodes.item(it) as? Element)?.takeIf { el -> el.tagName == tag }
        }
}
