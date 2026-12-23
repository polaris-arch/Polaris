package com.polaris2.app

import org.json.JSONArray
import org.json.JSONObject

/** Web serialization only: the Android window owns the attached surface and publication order. */
internal object AndroidFoldWebViewport {
    fun geometry(frame: FoldSurfaceFrame): JSONObject {
        val regions = JSONArray()
        for (feature in frame.regions) {
            val bounds = feature.bounds
            val region = JSONObject().put("kind", feature.kind).put("x", bounds.left).put("y", bounds.top)
                .put("orientation", feature.orientation.wireValue)
                .put("isSeparating", feature.isSeparating).put("occlusionType", feature.occlusionType)
                .put("width", bounds.width).put("height", bounds.height)
            if (feature.isFlatHinge) region.put("isFlatHinge", true)
            regions.put(region)
        }
        return JSONObject().put("width", frame.surface.width).put("height", frame.surface.height)
            .put("reservedRegions", regions)
            .put("multiWindow", frame.multiWindow)
            .apply { frame.windowAspectRatio?.let { put("windowAspectRatio", it) } }
    }

    fun script(geometry: JSONObject, side: AndroidPortraitBottomSide?, sequence: Long): String {
        when (side) {
            AndroidPortraitBottomSide.Right -> geometry.put("portraitBottomSide", "right")
            AndroidPortraitBottomSide.Left -> geometry.put("portraitBottomSide", "left")
            null -> geometry.remove("portraitBottomSide")
        }
        return """
            (() => {
              const value = $geometry, sequence = $sequence;
              if (window.__polarisAndroidViewport?.sequence > sequence) return;
              window.__polarisAndroidViewport = {value, sequence};
              window.dispatchEvent(new Event('polaris-android-viewport-change'));
            })();
        """.trimIndent()
    }
}
