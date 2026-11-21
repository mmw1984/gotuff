package dev.dioxus.main

import org.junit.Assert.assertEquals
import org.junit.Test

class UnpinEventsTest {
    @Test fun emptyDispatchIsSafe() {
        UnpinEvents().dispatch()
    }

    @Test fun listenerCanDetachWithoutReceivingStaleEvents() {
        val events = UnpinEvents()
        var count = 0
        val listener: () -> Unit = { count++ }
        events.add(listener)
        events.add(listener)
        events.dispatch()
        assertEquals(1, count)
        events.remove(listener)
        events.remove(listener)
        events.dispatch()
        assertEquals(1, count)
    }

    @Test fun listenersCanRemoveThemselvesDuringDispatch() {
        val events = UnpinEvents()
        var count = 0
        lateinit var listener: () -> Unit
        listener = { count++; events.remove(listener) }
        events.add(listener)
        events.dispatch()
        events.dispatch()
        assertEquals(1, count)
    }
}
