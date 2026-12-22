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
    private val nativeActivityMetadata = setOf("android.app.lib_name", "android.app.func_name")

    /** This producer invokes the legacy CLI or reuses its staged library; neither can consume a half-cutover. */
    fun requireLegacyLauncher(input: InputStream) {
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
        require(app.children("activity-alias").isEmpty()) { "Android product must not use a launcher alias" }

        val metadata = app.getElementsByTagName("meta-data")
        require((0 until metadata.length).none { (metadata.item(it) as Element).android("name") in nativeActivityMetadata }) {
            "NativeActivity metadata requires replacing the legacy Android build task and product entry together"
        }
        val activities = app.children("activity")
        val main = requireNotNull(activities.singleOrNull { it.android("name") == ".MainActivity" }) {
            "Android product manifest must declare one .MainActivity"
        }
        require(main.android("exported") == "true" && main.android("launchMode") == "singleTask") {
            ".MainActivity must retain its exported singleTask launcher"
        }
        val launchers = activities.flatMap { activity ->
            activity.children("intent-filter").mapNotNull { filter ->
                val categories = filter.children("category").map { it.android("name") }
                val actions = filter.children("action").map { it.android("name") }
                if (MAIN in actions && categories.any { it in launcherCategories })
                    Triple(activity, actions, categories)
                else null
            }
        }
        val launcher = launchers.singleOrNull()
        require(launcher != null && launcher.first === main && launcher.second == listOf(MAIN) &&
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
