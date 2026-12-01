package com.polaris2.app.vpn

import android.os.ParcelFileDescriptor
import android.os.SystemClock
import io.nekohasekai.libbox.CommandServer
import io.nekohasekai.libbox.TunOptions
import java.io.Closeable
import java.lang.reflect.InvocationHandler
import java.lang.reflect.InvocationTargetException
import java.lang.reflect.Method
import java.lang.reflect.Proxy

/** Fully configured Builder is private and never mutated after capture; establish replays its inputs. */
internal class AndroidTunSettings(
    val scope: TunScope,
    val rebuildRoutes: (List<String>, List<String>) -> AndroidTunSettings?,
    private val open: (() -> Unit) -> ParcelFileDescriptor,
) {
    fun establish(beforeSystemCall: () -> Unit = {}): ParcelFileDescriptor = open(beforeSystemCall)
}

internal data class AndroidTunRouteGraph(
    val incarnation: String,
    val revision: Long,
    val effectiveDigest: String,
    val controlRevision: Long,
)

/** Optional generated V1 binding. No reference to absent AAR types reaches Kotlin compilation. */
internal class AndroidNativeTunBridge(
    val attempt: MainKernelAttempt<CommandServer>,
    private val capture: (TunOptions) -> AndroidTunSettings,
    private val readAdmission: (CommandServer) -> RuntimeProtocolAdmission,
    private val current: () -> Unit,
    stillOwner: () -> Unit,
    onUnknown: (Throwable) -> Unit,
) : Closeable {
    private val owner = NativeTunOwner<AndroidTunSettings, ParcelFileDescriptor>(
        current, stillOwner, AndroidTunSettings::establish, { it.fd }, { it.scope }, onUnknown,
    )
    private var platformProxy: Any? = null

    fun installLegacy(settings: AndroidTunSettings, descriptor: ParcelFileDescriptor): Int = owner.installLegacy(settings, descriptor)
    fun currentScope(): TunScope? = owner.currentScope()
    override fun close() = owner.close()

    fun updateRoutes(graph: AndroidTunRouteGraph, expected: List<String>, target: List<String>,
                     deadlineElapsedMillis: Long): Boolean? = synchronized(attempt.operationLock) {
        fun checkDeadline() = check(SystemClock.elapsedRealtime() < deadlineElapsedMillis) { "android: route handover request expired" }
        checkDeadline()
        current()
        check(attempt.ownershipState() == "acknowledged") { "android: no acknowledged original TUN" }
        val server = checkNotNull(attempt.prepared.getNow(null))
        val update = server.javaClass.methods.singleOrNull { it.name == "updateAndroidTunRoutes" && it.parameterTypes.size == 6 }
            ?: return@synchronized null // Older AAR; no route settings have been attempted.
        check(platformProxy != null) { "android: no original V1 TUN" }
        val openerType = update.parameterTypes.last()
        check(update.parameterTypes.dropLast(1) == listOf(String::class.java, String::class.java, Long::class.javaPrimitiveType,
            String::class.java, Long::class.javaPrimitiveType) && update.returnType == Boolean::class.javaPrimitiveType)
        check(openerType.isInterface && openerType.name == "io.nekohasekai.libbox.AndroidTunRouteOpener")
        val open = openerType.methods.single { it.name == "open" }
        check(open.parameterTypes.toList() == listOf(Boolean::class.javaPrimitiveType) && open.returnType == Int::class.javaPrimitiveType)
        fun verifyGraph() {
            current()
            val admission = readAdmission(server)
            val identity = RuntimeProtocolAdmission.Identity(graph.incarnation, graph.revision.toString(), graph.effectiveDigest)
            check(admission.identity == identity && admission.controlRevision == graph.controlRevision.toString()) {
                "android: route handover graph is no longer active"
            }
        }
        verifyGraph()
        val changed = owner.updatePublishedRoutes({ it.rebuildRoutes(expected, target) }, ::checkDeadline) { ownerId, opener ->
            checkDeadline()
            val proxy = Proxy.newProxyInstance(openerType.classLoader, arrayOf(openerType)) { receiver, method, args ->
                objectMethod(receiver, method, args) ?: if (method == open) opener(checkNotNull(args)[0] as Boolean)
                    else error("android: unexpected native route opener method")
            }
            invoke(server, update, ownerId, graph.incarnation, graph.revision, graph.effectiveDigest, graph.controlRevision, proxy) as Boolean
        }
        if (changed) {
            try { verifyGraph() } catch (failure: Throwable) { throw NativeTunRouteUnconfirmed(failure) }
        }
        changed
    }

    fun register(server: CommandServer): Boolean {
        current()
        val setter = server.javaClass.methods.singleOrNull {
            it.name == "setRuntimeTunPlatform" && it.parameterTypes.size == 1
        } ?: return false // Old selected AAR: ordinary cold OpenTun, no native hot permission.
        check(platformProxy == null) { "android: native TUN bridge already registered" }
        val platformType = setter.parameterTypes.single()
        check(platformType.isInterface && platformType.name == "io.nekohasekai.libbox.RuntimeTunPlatform")
        val create = platformType.methods.single { it.name == "newTunSession" }
        check(create.parameterTypes.size == 3 && create.parameterTypes[0] == TunOptions::class.java)
        val sessionType = create.returnType
        check(sessionType.isInterface && sessionType.name == "io.nekohasekai.libbox.RuntimeTunSession" &&
            create.parameterTypes[1] == sessionType && create.parameterTypes[2].name == "io.nekohasekai.libbox.RuntimeTunReceipt")
        val proxy = Proxy.newProxyInstance(platformType.classLoader, arrayOf(platformType)) { receiver, method, arguments ->
            objectMethod(receiver, method, arguments) ?: when (method.name) {
                "runtimeTunVersion" -> 1
                "newTunSession" -> {
                    val args = checkNotNull(arguments)
                    val previous = args[1]?.let { value ->
                        check(Proxy.isProxyClass(value.javaClass)) { "android: native TUN previous session is foreign" }
                        val handler = Proxy.getInvocationHandler(value) as? SessionHandler
                            ?: error("android: native TUN previous session is foreign")
                        check(handler.bridge === this && handler.proxy === value) { "android: native TUN previous attempt differs" }
                        handler.session
                    }
                    val rawReceipt = checkNotNull(args[2])
                    val receipt = object : NativeTunReceipt {
                        override val ownerId = invoke(rawReceipt, rawReceipt.javaClass.getMethod("ownerID")) as String
                        override fun published() = invoke(rawReceipt, rawReceipt.javaClass.getMethod("published")) as Boolean
                    }
                    val session = owner.newSession(capture(args[0] as TunOptions), previous, receipt)
                    val handler = SessionHandler(this, session)
                    Proxy.newProxyInstance(sessionType.classLoader, arrayOf(sessionType), handler).also { handler.proxy = it }
                }
                else -> error("android: unknown native TUN platform method")
            }
        }
        current()
        invoke(server, setter, proxy)
        platformProxy = proxy // Keep the original callback object alive until exact native close.
        return true
    }

    private class SessionHandler(val bridge: AndroidNativeTunBridge, val session: NativeTunSession) : InvocationHandler {
        var proxy: Any? = null
        override fun invoke(receiver: Any, method: Method, args: Array<out Any?>?): Any? =
            objectMethod(receiver, method, args) ?: when (method.name) {
                "ownerID" -> session.ownerId
                "prepare" -> { session.prepare(); null }
                "fileDescriptor" -> session.fileDescriptor()
                "validate" -> { session.validate(); null }
                "abort" -> { session.abort(); null }
                "retire" -> { session.retire(); null }
                else -> error("android: unknown native TUN session method")
            }
    }

    companion object {
        private fun objectMethod(receiver: Any, method: Method, args: Array<out Any?>?): Any? = when (method.name) {
            "equals" -> receiver === args?.get(0)
            "hashCode" -> System.identityHashCode(receiver)
            "toString" -> "PolarisNativeTunV1"
            else -> null
        }
        private fun invoke(receiver: Any, method: Method, vararg args: Any?): Any? = try { method.invoke(receiver, *args) }
        catch (failure: InvocationTargetException) { throw failure.targetException }
    }
}
