package io.github.brpjerry.coversync

import org.junit.Assert.assertEquals
import org.junit.Test

class GaplessTest {
    // Bugs caught: 1, False positives: 0
    @Test
    fun theLastPacketIsCutToTheSample() {
        /** What the extractor makes of a count of samples. */
        fun us(samples: Long) = samples * 1_000_000 / 48_000
        for (samples in 480_000L..480_960L) {
            assertEquals("$samples", (480_960 - samples) % 960, opusPadding(us(samples), us(960)).toLong())
        }
        // Packets of 2.5 ms.
        assertEquals(1, opusPadding(us(480_119), us(120)))
    }
}
