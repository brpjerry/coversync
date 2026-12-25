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
}
