package com.polaris2.app.vpn

import org.json.JSONObject

/** Preserve the process receipt envelopes at the native JNI boundary. */
internal fun nativeLifecycleSink(send: (String) -> Unit): AndroidLifecycleSink =
    AndroidLifecycleSink { notice ->
        val payload = when (notice) {
            AndroidLifecycleNotice.SystemStartChanged -> JSONObject.quote("systemStartChanged")
            is AndroidLifecycleNotice.SetRouting -> JSONObject().put("setRouting", notice.mode).toString()
            is AndroidLifecycleNotice.Terminal -> JSONObject()
                .put("runId", notice.target.runId)
                .put("birthNonce", notice.target.birthNonce)
                .put("state", notice.state.wireValue)
                .toString()
        }
        send(payload)
    }
