package io.github.brpjerry.coversync

import org.junit.Assert.assertEquals
import org.junit.Test

/** The web UI's incomplete.test.ts. */
class TracklistTest {
    private fun gap(from: Int, to: Int, disc: Int? = null) = Gap(disc, from, to)

    private fun track(number: Int?, disc: Int? = null, discs: Int? = null) =
        Track(id = 0, title = "", artist = "", number = number, disc = disc, discs = discs, duration = 0, format = "FLAC")

    private fun album(vararg tracks: Track, incomplete: Incomplete? = null) = Album(
        id = "", title = "", artist = "", duration = 0, addedAt = 0, format = "FLAC",
        incomplete = incomplete, tracks = tracks.toList(),
    )

    /** `Disc 1: 1 2 (3–4) 5` for each disc. */
    private fun Album.lines() = discs().map { disc ->
        "${disc.label}:" + disc.rows.joinToString("") {
            when (it) {
                is Entry.Song -> " ${it.number}"
                is Entry.Missing -> " (${span(it.from, it.to)})"
            }
        }
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun whatsMissingIsNamedInDiscOrder() {
        fun words(vararg gaps: Gap, discs: List<Int> = emptyList(), unplaced: Int = 0) =
            Incomplete(gaps.toList(), discs, unplaced).words()
        assertEquals("Missing track 7", words(gap(7, 7)))
        assertEquals("Missing tracks 1, 3 and 5–6", words(gap(1, 1), gap(3, 3), gap(5, 6)))
        assertEquals(
            "Missing disc 1 track 4, disc 3 and disc 4 tracks 7–9",
            words(gap(4, 4, 1), gap(7, 9, 4), discs = listOf(3)),
        )
        assertEquals("Missing tracks 11–20 and disc 2", words(gap(11, 20), discs = listOf(2)))
        assertEquals("Missing at least 1 track (disc not specified)", words(unplaced = 1))
        assertEquals(
            "Missing disc 1 track 2 and at least 2 more tracks (disc not specified)",
            words(gap(2, 2, 1), unplaced = 2),
        )
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun missingTracksAreWhereTheyBelong() {
        assertEquals(listOf("Disc 1: 1"), album(track(1)).lines())
        assertEquals(
            listOf("Disc 1: 1 2 (3–4) 5 (6–8)"),
            album(track(1), track(2), track(5), incomplete = Incomplete(listOf(gap(3, 4), gap(6, 8)))).lines(),
        )
        assertEquals(
            listOf("Disc 1: 1 (2) 3", "Disc 2: 5 (6) 7"),
            album(track(1, 1), track(3, 1), track(5, 2), track(7, 2), incomplete = Incomplete(listOf(gap(2, 2), gap(6, 6)))).lines(),
        )
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aGapThatCouldBeOnEitherDiscIsBetweenThem() {
        val several = album(
            track(1, 1), track(2, 1), track(5, 3), track(6, 3),
            incomplete = Incomplete(listOf(gap(3, 4), gap(7, 8)), discs = listOf(2)),
        )
        assertEquals(
            listOf("Disc 1: 1 2", "Between discs 1 and 3: (3–4)", "Disc 2:", "Disc 3: 5 6", "After disc 3: (7–8)"),
            several.lines(),
        )
        assertEquals(
            listOf("Disc 1:", "Before disc 2: (1–2)", "Disc 2: 3", "Disc 3: 4"),
            album(track(3, 2), track(4, 3), incomplete = Incomplete(listOf(gap(1, 2)), discs = listOf(1))).lines(),
        )
        // The disc total says which disc is the last.
        val ends = Incomplete(listOf(gap(1, 1), gap(4, 4)))
        assertEquals(
            listOf("Disc 1: (1) 2", "Disc 2: 3 (4)"),
            album(track(2, 1, 2), track(3, 2, 2), incomplete = ends).lines(),
        )
        assertEquals("After disc 2: (4)", album(track(2, 1, 2), track(3, 2, 3), incomplete = ends).lines().last())
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aTrackWithoutANumberCountsByItsPlace() {
        assertEquals(listOf("Disc 1: 1 2"), album(track(null, 0), track(null)).lines())
    }
}
