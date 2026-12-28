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
)

/** A sync the user stopped half a second after that change. */
internal val stopped = LastSync(beganAt = 0, endedAt = 1_000_500, complete = false, stopped = true)

class SyncerTest {
    // Bugs caught: 0, False positives: 0
    @Test
    fun aSyncIsDueOnceTheLibraryHasBeenQuiet() {
        assertFalse(pending.dueAt(1_059, filled = true, last = null))
        assertTrue(pending.dueAt(1_060, filled = true, last = null))
        assertTrue(pending.copy(changedAt = null).dueAt(1_000, filled = true, last = null))
        assertFalse(pending.copy(pendingFiles = 0u).dueAt(1_060, filled = true, last = null))
        assertFalse(pending.copy(autoEnabled = false).dueAt(1_060, filled = true, last = null))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aNewFolderIsFilledThoughTheServerSeesNothingPending() {
        val new = pending.copy(pendingFiles = 0u)
        assertFalse(new.dueAt(1_059, filled = false, last = null))
        assertTrue(new.dueAt(1_060, filled = false, last = null))
        assertFalse(new.copy(autoEnabled = false).dueAt(1_060, filled = false, last = null))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aSyncStoppedByHandWaitsForTheLibraryToChange() {
        assertFalse(pending.dueAt(1_060, filled = true, stopped))
        assertFalse(pending.dueAt(100_000, filled = false, stopped))
        assertTrue(pending.copy(changedAt = 1_001).dueAt(1_061, filled = true, stopped))
        // Without Wi-Fi, say: nobody wanted that.
        assertTrue(pending.dueAt(1_060, filled = true, stopped.copy(stopped = false)))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun syncNowInSyncSetupStartsASyncAtOnce() {
        val asked = pending.copy(requested = true)
        assertTrue(asked.dueAt(1_000, filled = true, stopped))
        assertTrue(asked.copy(pendingFiles = 0u, autoEnabled = false).dueAt(1_000, filled = true, last = null))
    }
}
