package io.github.brpjerry.coversync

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
        assertEquals("/storage/1A2B-3C4D/Music", folderName(File("/storage/1A2B-3C4D/Music"), internal))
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
}
