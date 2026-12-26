package io.github.brpjerry.coversync

import androidx.media3.common.C
import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class QueueTest {
    /** The order it plays in, as the player walks it. */
    private fun Shuffled.played() =
        generateSequence(firstIndex.takeIf { it != C.INDEX_UNSET }) { getNextIndex(it).takeIf { next -> next != C.INDEX_UNSET } }.toList()

    private fun Any.played() = (this as Shuffled).played()

    // Bugs caught: 0, False positives: 0
    @Test
    fun aShuffledQueueStartsWithTheCurrentTrackAndPlaysAllOthers() {
        val played = Shuffled.from(7, 20, Random(1)).played()
        assertEquals(7, played.first())
        assertEquals((0 until 20).toList(), played.sorted())
        assertNotEquals((0 until 20).toList() - 7, played.drop(1))
        // An album played as a whole starts anywhere.
        assertEquals((0 until 20).toList(), Shuffled.from(C.INDEX_UNSET, 20, Random(1)).played().sorted())
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun theWayBackIsTheWayItCame() {
        val order = Shuffled(listOf(2, 0, 3, 1))
        val back = generateSequence(order.lastIndex) { order.getPreviousIndex(it).takeIf { index -> index != C.INDEX_UNSET } }
        assertEquals(listOf(1, 3, 0, 2), back.toList())
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun tracksAddedToAShuffledQueueComeLastOrNext() {
        val order = Shuffled(listOf(2, 0, 3, 1))
        assertEquals(listOf(2, 0, 3, 1, 4, 5), order.cloneAndInsert(4, 2).played())
        // Two after track 0, which plays: the ones behind it have moved up.
        val added = order.cloneAndInsert(1, 2)
        assertEquals(listOf(4, 0, 5, 3, 1, 2), added.played())
        assertEquals(listOf(4, 0, 1, 2, 5, 3), added.next(0, 2).played())
        // After the last one in the list, but not in the order.
        assertEquals(listOf(2, 0, 3, 4, 1), order.cloneAndInsert(4, 1).next(3, 1).played())
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun removedTracksLeaveTheOrderOfTheOthers() {
        assertEquals(listOf(1, 0), Shuffled(listOf(3, 0, 2, 1)).cloneAndRemove(0, 2).played())
        assertEquals(emptyList<Int>(), Shuffled(listOf(1, 0)).cloneAndRemove(0, 2).played())
    }
}
