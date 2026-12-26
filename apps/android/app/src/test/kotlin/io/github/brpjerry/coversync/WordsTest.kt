package io.github.brpjerry.coversync

import io.github.brpjerry.coversync.engine.Progress
import io.github.brpjerry.coversync.engine.Status
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class WordsTest {
    private val internal = File("/storage/emulated/0")

    // Bugs caught: 0, False positives: 0
    @Test
    fun aPickedFolderHasAPathOnThePhonesStorage() {
        assertEquals(File("/storage/emulated/0/Music/Coversync"), pickedFolder("primary:Music/Coversync", internal))
        assertEquals(File("/storage/1A2B-3C4D/Music"), pickedFolder("1A2B-3C4D:Music", internal))
        // A whole volume would mix the Library with everything else on it.
        for (none in listOf("primary:", "1A2B-3C4D:", "primary", "", "home:Music", "primary:../x", "primary:a/../../x")) {
            assertNull(none, pickedFolder(none, internal))
        }
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aFolderIsNamedFromTheStorageItIsOn() {
        assertEquals("Music/Coversync", folderName(File("/storage/emulated/0/Music/Coversync"), internal))
        assertEquals("Music on the SD card", folderName(File("/storage/1A2B-3C4D/Music"), internal))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun lengthsAreRoundedAsAWhole() {
        assertEquals("3:07", duration(187_400))
        assertEquals("1:00", duration(59_600))
        assertEquals("1:02:45", duration(3_765_000))
        assertEquals("37 min", longDuration(37 * 60_000L + 29_000))
        assertEquals("1 h 0 min", longDuration(59 * 60_000L + 40_000))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aTracksQualityIsItsBitDepthOrElseItsBitrate() {
        val track = Track(id = 1, title = "", artist = "", duration = 0, format = "FLAC")
        assertEquals("FLAC · 16/44.1", track.copy(bitDepth = 16, sampleRate = 44_100, bitrate = 900).quality())
        assertEquals("FLAC · 24/96", track.copy(bitDepth = 24, sampleRate = 96_000).quality())
        assertEquals("MP3 · 320 kbps", track.copy(format = "MP3", sampleRate = 44_100, bitrate = 320).quality())
        assertEquals("FLAC", track.quality())
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun thePageSaysWhatASyncWaitsFor() {
        val wifi = Phone(online = true, unmetered = true, charging = false)
        fun why(
            status: Status = pending, phone: Phone = wifi, last: LastSync? = null, now: Long = 1_060_000,
        ) = waitWords(status, phone, last, now) { "$it" }

        assertEquals("Auto sync is off for this phone.", why(pending.copy(autoEnabled = false)))
        assertEquals("Syncs once the phone is on Wi-Fi.", why(phone = wifi.copy(unmetered = false)))
        assertEquals("Syncs once the phone is on Wi-Fi and charging.", why(pending.copy(chargingOnly = true)))
        assertEquals("Syncs at 1060000 if nothing else changes.", why(now = 1_059_999))
        assertEquals("The next sync starts soon.", why())
        val stopped = LastSync(
            beganAt = 0, endedAt = 1_000_001, complete = false, stopped = true, message = null,
            files = 0, bytes = 0, deleted = 0, shortBytes = 0, failed = 0, failures = emptyList(),
        )
        val waits = "The last sync was stopped. The next one starts when your library changes."
        assertEquals(waits, why(last = stopped))
        assertEquals(waits, why(last = stopped, now = 1_059_999))
        // The library changed since.
        assertEquals("Syncs at 1060000 if nothing else changes.", why(last = stopped.copy(endedAt = 999_999), now = 1_059_999))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun theTimeLeftIsWhatTheRestTakesAtThisRate() {
        val progress = Progress(files = 1u, filesTotal = 9u, bytes = 100u, bytesTotal = 1_300u, rate = 10u, downloading = emptyList())
        assertEquals("About 2 min", progress.timeLeft())
        assertEquals("Less than a minute", progress.copy(rate = 100u).timeLeft())
        assertNull(progress.copy(rate = 0u).timeLeft())
        assertNull(progress.copy(bytes = 1_300u).timeLeft())
    }
}
