package dev.dioxus.main

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class LiveUpdateNotifierTest {
    @Test fun matchesAppRoundingAndNowThreshold() {
        assertEquals("Now", LiveUpdateNotifier.formatEtaLabel(1L))
        assertEquals("Now", LiveUpdateNotifier.formatEtaLabel(29_999L))
        assertEquals("1min", LiveUpdateNotifier.formatEtaLabel(30_000L))
        assertEquals("1min", LiveUpdateNotifier.formatEtaLabel(89_999L))
        assertEquals("2min", LiveUpdateNotifier.formatEtaLabel(90_000L))
        assertEquals("2min", LiveUpdateNotifier.formatEtaLabel(140_000L))
        assertEquals("3min", LiveUpdateNotifier.formatEtaLabel(150_000L))
        assertEquals("3min", LiveUpdateNotifier.formatEtaLabel(180_000L))
        assertEquals("59min", LiveUpdateNotifier.formatEtaLabel(59 * 60_000L))
    }

    @Test fun formatsHoursCompactlyWithinChipLimit() {
        assertEquals("1h", LiveUpdateNotifier.formatEtaLabel(60 * 60_000L))
        assertEquals("1h5m", LiveUpdateNotifier.formatEtaLabel(65 * 60_000L))
        assertEquals("24h", LiveUpdateNotifier.formatEtaLabel(24 * 60 * 60_000L))
        for (ms in listOf(10_000L, 60_000L, 180_000L, 15 * 60_000L, 59 * 60_000L, 60 * 60_000L, 65 * 60_000L, 125 * 60_000L, 1440 * 60_000L)) {
            val label = LiveUpdateNotifier.formatEtaLabel(ms)
            assertTrue("label '$label' exceeds 7-char chip limit", label.length <= 7)
            assertTrue("label '$label' should not contain ':'", !label.contains(':'))
        }
    }

    @Test fun refreshDelayAlignsWithRoundingBoundaries() {
        assertEquals(5_050L, LiveUpdateNotifier.nextLabelBoundaryDelayMs(155_000L))
        assertEquals(60_000L, LiveUpdateNotifier.nextLabelBoundaryDelayMs(149_950L))
        assertEquals(5_050L, LiveUpdateNotifier.nextLabelBoundaryDelayMs(35_000L))
        assertEquals(25_000L, LiveUpdateNotifier.nextLabelBoundaryDelayMs(25_000L))
        assertEquals(1L, LiveUpdateNotifier.nextLabelBoundaryDelayMs(0L))
        assertEquals(5_050L, LiveUpdateNotifier.nextRefreshDelayMs(155_000L))
        assertEquals(20_000L, LiveUpdateNotifier.nextRefreshDelayMs(149_950L))
        assertEquals(20_000L, LiveUpdateNotifier.nextRefreshDelayMs(25_000L))
        assertEquals(10_000L, LiveUpdateNotifier.nextRefreshDelayMs(10_000L))
        assertEquals(1L, LiveUpdateNotifier.nextRefreshDelayMs(0L))
    }

    @Test fun routePinJsonRoundTripsForProcessDeathRecovery() {
        val now = 1_700_000_000_000L
        val original = RoutePin(
            route = "A21",
            destination = "紅磡站",
            stop = "金馬倫道, 彌敦道",
            departureEpochMs = now + 180_000L,
            windowMs = 900_000L,
        )
        val parsed = RoutePin.parse(original.toJson(), now = now)
        assertEquals(original, parsed)
    }
}
