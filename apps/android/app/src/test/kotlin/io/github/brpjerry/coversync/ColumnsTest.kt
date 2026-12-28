package io.github.brpjerry.coversync

import androidx.compose.ui.unit.dp
import io.github.brpjerry.coversync.ui.columnChoice
import io.github.brpjerry.coversync.ui.phonesWide
import org.junit.Assert.assertEquals
import org.junit.Test

class ColumnsTest {
    // Bugs caught: 0, False positives: 0
    @Test
    fun widerWindowsHaveMoreColumns() {
        for (upright in listOf(320.dp, 411.dp, 480.dp)) assertEquals(2..4, columnChoice(phonesWide(upright)))
        assertEquals("a phone on its side", 5..9, columnChoice(phonesWide(915.dp)))
        assertEquals("a tablet", 6..12, columnChoice(phonesWide(1280.dp)))
    }
}
