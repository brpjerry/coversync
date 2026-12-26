package io.github.brpjerry.coversync

import io.github.brpjerry.coversync.engine.Status
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Three files to sync since second 1,000, by a phone that waits for a minute of quiet and for Wi-Fi. */
internal val pending = Status(
    pendingFiles = 3u,
    pendingBytes = 90u,
    preparing = 0u,
    requested = false,
    changedAt = 1_000,
    autoEnabled = true,
    quietSeconds = 60u,
    unmeteredOnly = true,
    chargingOnly = false,
    lastAt = null,
    lastOutcome = null,
)

class SyncerTest {
    // Bugs caught: 0, False positives: 0
    @Test
    fun aSyncIsDueOnceTheLibraryHasBeenQuiet() {
        assertFalse(pending.dueAt(1_059, filled = true))
        assertTrue(pending.dueAt(1_060, filled = true))
        assertTrue(pending.copy(changedAt = null).dueAt(1_000, filled = true))
        assertFalse(pending.copy(pendingFiles = 0u).dueAt(1_060, filled = true))
        assertFalse(pending.copy(autoEnabled = false).dueAt(1_060, filled = true))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aNewFolderIsFilledThoughTheServerSeesNothingPending() {
        val new = pending.copy(pendingFiles = 0u)
        assertFalse(new.dueAt(1_059, filled = false))
        assertTrue(new.dueAt(1_060, filled = false))
        assertFalse(new.copy(autoEnabled = false).dueAt(1_060, filled = false))
    }
}
