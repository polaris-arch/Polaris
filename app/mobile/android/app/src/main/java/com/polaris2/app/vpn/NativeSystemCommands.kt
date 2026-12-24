package com.polaris2.app.vpn

import com.fasterxml.jackson.annotation.JsonAutoDetect
import com.fasterxml.jackson.annotation.PropertyAccessor
import com.fasterxml.jackson.databind.DeserializationFeature
import com.fasterxml.jackson.databind.ObjectMapper
import java.lang.reflect.InvocationTargetException
import org.json.JSONObject

@Target(AnnotationTarget.FUNCTION)
@Retention(AnnotationRetention.RUNTIME)
internal annotation class Command

@Target(AnnotationTarget.CLASS)
@Retention(AnnotationRetention.RUNTIME)
internal annotation class InvokeArg

internal class NativeCommandRequest(
    private val payload: String,
    private val reply: (String?, String?) -> Unit,
) {
    fun <T> parseArgs(type: Class<T>): T = mapper.readValue(payload, type)

    fun resolve(result: JSONObject? = null) = reply(result?.toString() ?: "null", null)

    fun reject(message: String?, code: String? = null) {
        reply(null, JSONObject().put("message", message).put("code", code).toString())
    }

    private companion object {
        val mapper = ObjectMapper()
            .disable(DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES)
            .enable(DeserializationFeature.FAIL_ON_NULL_FOR_PRIMITIVES)
            .setVisibility(PropertyAccessor.FIELD, JsonAutoDetect.Visibility.ANY)
    }
}

/** The Activity owns the only command receiver and forwards its existing reply. */
internal class NativeSystemCommands(private val receiver: Any) {
    private val methods = receiver.javaClass.declaredMethods
        .filter { it.isAnnotationPresent(Command::class.java) }
        .associateBy { method ->
            check(method.parameterTypes.contentEquals(arrayOf(NativeCommandRequest::class.java)))
            method.name
        }

    fun dispatch(command: String, payload: String, reply: (String?, String?) -> Unit) {
        val request = NativeCommandRequest(payload, reply)
        val method = methods[command]
        if (method == null) {
            request.reject("No Android command $command")
            return
        }
        try {
            method.invoke(receiver, request)
        } catch (error: InvocationTargetException) {
            val cause = error.targetException
            request.reject(cause.message?.takeIf(String::isNotEmpty) ?: cause.toString())
        } catch (error: ReflectiveOperationException) {
            request.reject(error.message ?: error.toString())
        }
    }
}
