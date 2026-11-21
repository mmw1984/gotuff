package dev.dioxus.main

class UnpinEvents {
    private val listeners = mutableSetOf<() -> Unit>()

    fun add(listener: () -> Unit) { listeners.add(listener) }
    fun remove(listener: () -> Unit) { listeners.remove(listener) }
    fun dispatch() { listeners.toList().forEach { it() } }
}
