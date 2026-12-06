package dev.dioxus.main

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class RoutePinTest {
    private val valid = """{"route":"1A","destination":"Central","stop":"Pier","departureEpochMs":2000}"""

    @Test fun defaultWindow() {
        val route = RoutePin.parse(valid, 1000)
        assertEquals("1A", route.route)
        assertEquals(900_000L, route.windowMs)
    }

    @Test fun explicitWindow() {
        assertEquals(500L, RoutePin.parse(valid.dropLast(1) + ",\"windowMs\":500}", 1000).windowMs)
    }

    @Test fun rejectsEmptyAndMalformed() {
        for (json in listOf("", "{}", "null", "[]", "not json")) {
            assertThrows(IllegalArgumentException::class.java) { RoutePin.parse(json, 1000) }
        }
    }


    @Test fun languageDefaultsToChineseAndRoundTrips() {
        assertEquals("zh", RoutePin.parse(valid, 1000).lang)
        val json = valid.dropLast(1) + ",\"lang\":\"en\"}"
        assertEquals("en", RoutePin.parse(json, 1000).lang)
    }

    @Test fun rejectsInvalidLanguage() {
        val json = valid.dropLast(1) + ",\"lang\":\"fr\"}"
        assertThrows(IllegalArgumentException::class.java) { RoutePin.parse(json, 1000) }
    }

    @Test fun rejectsInvalidFields() {
        for (json in listOf(
            valid.replace("1A", " "),
            valid.replace("2000", "1000"),
            valid.replace("2000", "999999999"),
            valid.replace("2000", "2000.5"),
            valid.replace("2000", "\"2000\""),
            valid.dropLast(1) + ",\"windowMs\":0}",
            valid.dropLast(1) + ",\"windowMs\":-1}",
            "x".repeat(8193)
        )) {
            assertThrows(IllegalArgumentException::class.java) { RoutePin.parse(json, 1000) }
        }
    }
}
