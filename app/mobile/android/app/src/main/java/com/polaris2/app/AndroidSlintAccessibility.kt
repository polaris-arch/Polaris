package com.polaris2.app

import android.graphics.Rect
import android.os.Bundle
import android.view.MotionEvent
import android.view.View
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityManager
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityNodeInfo.AccessibilityAction
import android.view.accessibility.AccessibilityNodeProvider
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat
import org.json.JSONArray

/** Exposes the existing Slint surface through Android's virtual accessibility nodes. */
internal class AndroidSlintAccessibility(
    private val surface: View,
    private val isCurrent: (revision: Long) -> Boolean,
    private val activate: (revision: Long, id: Int, command: Int) -> Boolean,
) : View.AccessibilityDelegate() {
    private val manager = surface.context.getSystemService(AccessibilityManager::class.java)
    private val position = IntArray(2)
    private var nodes = emptyMap<Int, Node>()
    private var revision = 0L
    private var focused = NO_NODE
    private var hovered = NO_NODE

    private data class Node(
        val id: Int, val bounds: Rect, val role: String, val flags: Int, val scroll: Int,
        val label: String, val value: String, val checked: Boolean?,
        val selected: Boolean, val password: Boolean, val editable: Boolean,
    ) {
        fun has(flag: Int) = flags and flag != 0
        fun canScroll(direction: Int) = scroll and direction != 0
    }

    init {
        surface.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_YES
        surface.accessibilityDelegate = this
    }

    fun show(revision: Long, scrolled: Boolean, encoded: String) {
        val values = JSONArray(encoded)
        val next = LinkedHashMap<Int, Node>(values.length())
        for (index in 0 until values.length()) {
            val item = values.getJSONObject(index)
            val bounds = item.getJSONArray("bounds")
            val id = item.getInt("id")
            next[id] = Node(
                id, Rect(bounds.getInt(0), bounds.getInt(1), bounds.getInt(2), bounds.getInt(3)),
                item.getString("role"), item.getInt("flags"), item.getInt("scroll"), item.getString("label"),
                item.getString("value"), if (item.isNull("checked")) null else item.getBoolean("checked"),
                item.getBoolean("selected"), item.getBoolean("password"), item.getBoolean("editable"),
            )
        }
        this.revision = revision
        replace(next)
        if (scrolled) send(HOST_VIEW_ID, AccessibilityEvent.TYPE_VIEW_SCROLLED)
    }

    fun clear() {
        revision = 0L
        replace(emptyMap())
    }

    private fun available() = revision != 0L && isCurrent(revision)

    private fun replace(next: Map<Int, Node>) {
        if (nodes == next) return
        val previousInput = nodes.values.firstOrNull { it.has(INPUT_FOCUSED) }?.id
        nodes = next
        if (focused !in next) {
            if (focused != NO_NODE) send(focused, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED)
            focused = NO_NODE
        }
        if (hovered !in next) {
            if (hovered != NO_NODE) send(hovered, AccessibilityEvent.TYPE_VIEW_HOVER_EXIT)
            hovered = NO_NODE
        }
        send(HOST_VIEW_ID, AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED)
        val input = next.values.firstOrNull { it.has(INPUT_FOCUSED) }?.id
        if (input != null && input != previousInput) send(input, AccessibilityEvent.TYPE_VIEW_FOCUSED)
    }

    fun dispatchHover(event: MotionEvent): Boolean {
        if (!manager.isTouchExplorationEnabled || !available()) return false
        val previous = hovered
        when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> {
                surface.getLocationOnScreen(position)
                val x = (event.rawX - position[0]).toInt()
                val y = (event.rawY - position[1]).toInt()
                hovered = nodes.values.lastOrNull { it.bounds.contains(x, y) }?.id ?: NO_NODE
            }
            MotionEvent.ACTION_HOVER_EXIT -> hovered = NO_NODE
            else -> return false
        }
        if (previous != hovered) {
            if (hovered != NO_NODE) send(hovered, AccessibilityEvent.TYPE_VIEW_HOVER_ENTER)
            if (previous != NO_NODE) send(previous, AccessibilityEvent.TYPE_VIEW_HOVER_EXIT)
        }
        return previous != NO_NODE || hovered != NO_NODE
    }

    private fun send(id: Int, type: Int) {
        if (!manager.isEnabled || !surface.isAttachedToWindow) return
        @Suppress("DEPRECATION")
        val event = AccessibilityEvent.obtain(type)
        event.packageName = surface.context.packageName
        event.className = nodes[id]?.role ?: View::class.java.name
        event.setSource(surface, id)
        if (type == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED) {
            event.contentChangeTypes = AccessibilityEvent.CONTENT_CHANGE_TYPE_SUBTREE
        }
        surface.parent?.requestSendAccessibilityEvent(surface, event)
    }

    private val provider = object : AccessibilityNodeProvider() {
        @Suppress("DEPRECATION") // AccessibilityNodeInfo(View) is API 30.
        override fun createAccessibilityNodeInfo(id: Int): AccessibilityNodeInfo? {
            if (id == HOST_VIEW_ID) {
                return AccessibilityNodeInfo.obtain(surface).apply {
                    surface.onInitializeAccessibilityNodeInfo(this)
                    if (available()) nodes.keys.forEach { addChild(surface, it) }
                }
            }
            if (!available()) return null
            val node = nodes[id] ?: return null
            val visible = Rect()
            if (!surface.getLocalVisibleRect(visible) || !visible.intersect(node.bounds)) return null
            surface.getLocationOnScreen(position)
            return AccessibilityNodeInfo.obtain().apply {
                setSource(surface, id)
                setParent(surface)
                packageName = surface.context.packageName
                className = node.role
                if (node.role == "android.widget.TextView") text = node.label
                else contentDescription = node.label
                if (node.value.isNotEmpty()) AccessibilityNodeInfoCompat.wrap(this).stateDescription = node.value
                isVisibleToUser = true
                setBoundsInParent(visible)
                visible.offset(position[0], position[1])
                setBoundsInScreen(visible)
                isEnabled = node.has(ENABLED)
                isFocusable = true
                isFocused = node.has(INPUT_FOCUSED)
                isAccessibilityFocused = focused == id
                isSelected = node.selected
                isCheckable = node.checked != null
                isChecked = node.checked == true
                isPassword = node.password
                isEditable = node.editable
                if (node.has(ACTIVATE) || node.has(EXPAND)) {
                    isClickable = true
                    addAction(AccessibilityAction.ACTION_CLICK)
                    if (node.editable && !isFocused) addAction(AccessibilityAction.ACTION_FOCUS)
                }
                if (node.has(EXPAND)) addAction(AccessibilityAction.ACTION_EXPAND)
                val canForward = node.has(INCREMENT) || node.canScroll(SCROLL_FORWARD)
                val canBackward = node.has(DECREMENT) || node.canScroll(SCROLL_BACKWARD)
                isScrollable = canForward || canBackward
                if (canForward) addAction(AccessibilityAction.ACTION_SCROLL_FORWARD)
                if (canBackward) addAction(AccessibilityAction.ACTION_SCROLL_BACKWARD)
                addAction(if (isAccessibilityFocused) AccessibilityAction.ACTION_CLEAR_ACCESSIBILITY_FOCUS
                    else AccessibilityAction.ACTION_ACCESSIBILITY_FOCUS)
            }
        }

        override fun findFocus(focus: Int): AccessibilityNodeInfo? = when (focus) {
            AccessibilityNodeInfo.FOCUS_ACCESSIBILITY -> createAccessibilityNodeInfo(focused)
            AccessibilityNodeInfo.FOCUS_INPUT -> nodes.values.firstOrNull { it.has(INPUT_FOCUSED) }
                ?.let { createAccessibilityNodeInfo(it.id) }
            else -> null
        }

        override fun performAction(id: Int, action: Int, arguments: Bundle?): Boolean {
            if (id == HOST_VIEW_ID) return surface.performAccessibilityAction(action, arguments)
            if (!available()) return false
            val node = nodes[id] ?: return false
            return when (action) {
                AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS -> {
                    if (id == focused || !manager.isEnabled) return false
                    if (focused != NO_NODE) send(focused, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED)
                    focused = id
                    send(id, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED)
                    true
                }
                AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS -> {
                    if (id != focused) return false
                    focused = NO_NODE
                    send(id, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED)
                    true
                }
                AccessibilityNodeInfo.ACTION_CLICK -> when {
                    node.has(ACTIVATE) -> activate(revision, id, 0)
                    node.has(EXPAND) -> activate(revision, id, 3)
                    else -> false
                }
                AccessibilityNodeInfo.ACTION_FOCUS -> node.editable && node.has(ACTIVATE) && activate(revision, id, 0)
                AccessibilityNodeInfo.ACTION_EXPAND -> node.has(EXPAND) && activate(revision, id, 3)
                AccessibilityNodeInfo.ACTION_SCROLL_FORWARD -> when {
                    node.has(INCREMENT) -> activate(revision, id, 1)
                    node.canScroll(SCROLL_FORWARD) -> activate(revision, id, 4)
                    else -> false
                }
                AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD -> when {
                    node.has(DECREMENT) -> activate(revision, id, 2)
                    node.canScroll(SCROLL_BACKWARD) -> activate(revision, id, 5)
                    else -> false
                }
                else -> false
            }
        }
    }

    override fun getAccessibilityNodeProvider(host: View): AccessibilityNodeProvider = provider

    private companion object {
        const val HOST_VIEW_ID = View.NO_ID
        const val NO_NODE = Int.MIN_VALUE
        const val ENABLED = 1
        const val INPUT_FOCUSED = 4
        const val ACTIVATE = 8
        const val INCREMENT = 16
        const val DECREMENT = 32
        const val EXPAND = 64
        const val SCROLL_FORWARD = 1
        const val SCROLL_BACKWARD = 2
    }
}
