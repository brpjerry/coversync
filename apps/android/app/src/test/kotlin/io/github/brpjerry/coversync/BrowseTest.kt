package io.github.brpjerry.coversync

import com.ibm.icu.text.Collator
import com.ibm.icu.text.RuleBasedCollator
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test

class BrowseTest {
    /** As the app has it from Android, which has the same code under another name. */
    private val words = (Collator.getInstance(Locale.ENGLISH) as RuleBasedCollator).run {
        strength = Collator.PRIMARY
        numericCollation = true
        Comparator<String> { a, b -> compare(a, b) }
    }

    private fun album(
        title: String,
        artist: String = "",
        year: Int? = null,
        genre: String? = null,
        added: Long = 0,
        sorts: Map<String, String> = emptyMap(),
        filters: Map<String, List<String>> = emptyMap(),
    ) = Album(
        id = title, title = title, artist = artist, year = year, genre = genre, duration = 0, addedAt = added,
        format = "FLAC", sortValues = sorts, filterValues = filters, tracks = emptyList(),
    )

    private fun tagged(tag: String, vararg values: String) = album("", filters = mapOf(tag to values.toList()))

    private val collections = listOf(
        tagged("collection", "B"),
        tagged("collection"),
        tagged("collection", "A", "B"),
        tagged("collection"),
        tagged("collection", "None"),
    )

    // The web UI's filters.test.ts. Bugs caught: 0, False positives: 0
    @Test
    fun albumsWithoutAValueCountLastApartFromAValueNamedNone() {
        assertEquals(
            listOf(TagValue("A", 1), TagValue("B", 2), TagValue("None", 1), TagValue(NONE, 2)),
            collections.tagValues("collection", words),
        )
    }

    // The web UI's filters.test.ts. Bugs caught: 0, False positives: 0
    @Test
    fun albumsWithoutAValueArePickedBesidePickedValues() {
        fun pick(vararg values: String) =
            collections.indices.filter { mapOf("collection" to values.toList()).matcher(listOf("collection"))(collections[it]) }
        assertEquals(listOf(1, 3), pick(NONE))
        assertEquals(listOf(1, 2, 3), pick(NONE, "A"))
        assertEquals(listOf(4), pick("None"))
    }

    // The web UI's filters.test.ts. Bugs caught: 0, False positives: 0
    @Test
    fun anAlbumWithoutTheTagHasNoValueOfIt() {
        assertEquals(emptyList<TagValue>(), listOf(album("")).tagValues("collection", words))
    }

    // The web UI's filters.test.ts. Bugs caught: 0, False positives: 0
    @Test
    fun noYearGoesAfterYearZero() {
        val years = listOf(tagged("date"), tagged("date", "0"), tagged("date", "2004"))
        assertEquals(listOf("2004", "0", NONE), years.tagValues("date", words).map { it.value })
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun spellingsThatDifferInCaseAreOneValue() {
        val albums = listOf(tagged("genre", "rock"), tagged("genre", "Rock", "ROCK"), tagged("genre", "Rock"))
        assertEquals(listOf(TagValue("Rock", 3)), albums.tagValues("genre", words))
        val picked = emptyMap<String, List<String>>().toggled("genre", "ROCK")
        assertEquals(3, albums.count(picked.matcher(listOf("genre"))))
        assertEquals(emptyList<String>(), picked.toggled("genre", "rock")["genre"])
        // Picked values stay listed when no album has them any more.
        assertEquals(listOf(TagValue("Jazz", 0), TagValue("Rock", 3)), albums.tagValues("genre", words, listOf("Jazz", "rock")))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun anAlbumNeedsAValueOfEveryTag() {
        val both = album("both", filters = mapOf("genre" to listOf("Rock"), "date" to listOf("1975")))
        val one = album("one", filters = mapOf("genre" to listOf("Rock"), "date" to listOf("1980")))
        val filters = mapOf("genre" to listOf("Rock", "Pop"), "date" to listOf("1975"))
        val tags = listOf("genre", "date")
        assertEquals(listOf(both), listOf(both, one).filter(filters.matcher(tags)))
        // A tag's own counts leave its picks out, and tags no longer offered don't filter.
        assertEquals(listOf(both, one), listOf(both, one).filter(filters.matcher(tags, skip = "date")))
        assertEquals(listOf(both, one), listOf(both, one).filter(filters.matcher(listOf("genre"))))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun aSearchFindsAllItsWordsWhateverTheirAccents() {
        val album = album("Ágúst ガール", artist = "Sigur Rós", year = 1999, genre = "Post-Rock")
        fun finds(query: String) = search(query)?.invoke(album.haystack())
        assertEquals(true, finds("agust ros 1999"))
        assertEquals(false, finds("ros 2000"))
        assertEquals(null, finds(" "))
        // As a Japanese keyboard may type them: a wide space and letters, and narrow kana.
        assertEquals(true, finds("ＲＯＳ　ｶﾞｰﾙ"))
    }

    // Bugs caught: 0, False positives: 0
    @Test
    fun albumsSortAsTheWebUiHasThem() {
        val a = album("Vol. 10", artist = "björk", year = 1995, added = 3, sorts = mapOf("label" to "b"))
        val b = album("Vol. 9", artist = "Bjork", year = 1995, added = 1, genre = "Pop")
        val c = album("Zero", artist = "ABBA", added = 2, sorts = mapOf("label" to "A"))
        val d = album("Early", artist = "Bjork", year = 1993, added = 2)
        val all = listOf(a, b, c, d)
        fun by(tag: String) = all.sortedByTag(tag, words)
        // Accents and case don't count, numbers count as numbers, and ties go by year, then title.
        assertEquals(listOf(c, d, b, a), by("album_artist"))
        assertEquals(listOf(d, b, a, c), by("album"))
        // Newest first, those without a year last.
        assertEquals(listOf(b, a, d, c), by("date"))
        assertEquals(listOf(a, c, d, b), by("added"))
        assertEquals(listOf(b, c, d, a), by("genre"))
        assertEquals(listOf(c, a, d, b), by("label"))
    }
}
