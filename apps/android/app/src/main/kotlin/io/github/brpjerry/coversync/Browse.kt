package io.github.brpjerry.coversync

import java.text.Normalizer

// Searching, sorting and filtering albums as the web UI does (its +page.svelte
// and filters.ts): the same words and picks find the same albums, in the same order.

private val MARKS = Regex("\\p{M}")
private val SPACE = Regex("\\s+")

/** Lowercased text without accents, for searching. */
fun fold(text: String): String = Normalizer.normalize(text, Normalizer.Form.NFKD).replace(MARKS, "").lowercase()

/** What a search looks through. */
fun Album.haystack(): String = fold("$title $artist ${genre ?: ""} ${year ?: ""}")

/** A search for all words of [query], in [fold]ed text. None without words. */
fun search(query: String): ((String) -> Boolean)? {
    val words = fold(query).split(SPACE).filter { it.isNotEmpty() }
    return if (words.isEmpty()) null else { text -> words.all { it in text } }
}

/** Dates run newest first, everything else A to Z. */
private val NEWEST_FIRST = setOf("added", "date", "release_date", "original_date", "encoding_time", "tagging_time")

private fun Album.sortValue(by: String): Any? = when (by) {
    "added" -> addedAt
    "album_artist" -> artist
    "album" -> title
    "date" -> year?.toLong()
    "genre" -> genre
    else -> sortValues[by]
}.takeUnless { it == "" }

/** Sorted [by] a tag: albums without it last, and equal ones by artist, year and title. [words] compares texts. */
fun List<Album>.sortedByTag(by: String, words: Comparator<String>): List<Album> {
    val values = Comparator<Any> { a, b -> if (a is Long && b is Long) a.compareTo(b) else words.compare("$a", "$b") }
    val order = if (by in NEWEST_FIRST) values.reversed() else values
    return sortedWith(
        compareBy<Album, Any?>(nullsLast(order)) { it.sortValue(by) }
            .thenBy(words) { it.artist }
            .thenBy { it.year ?: 0 }
            .thenBy(words) { it.title },
    )
}

/** Picked values by tag. An album needs one of the picked values of every tag that has any. */
typealias Filters = Map<String, List<String>>

/** An album without a value of a tag has this one, listed as "None". */
const val NONE = ""

fun valueLabel(value: String): String = if (value == NONE) "None" else value

/** Values that differ only in case are one value to filter by. */
private fun key(value: String) = Normalizer.normalize(value, Normalizer.Form.NFC).lowercase()

private fun Album.values(tag: String) = filterValues[tag]?.ifEmpty { listOf(NONE) }.orEmpty()

fun Filters.isPicked(tag: String, value: String): Boolean = get(tag).orEmpty().any { key(it) == key(value) }

/** With [value] picked, or no longer if it was. */
fun Filters.toggled(tag: String, value: String): Filters {
    val picked = get(tag).orEmpty()
    val now = if (isPicked(tag, value)) picked.filter { key(it) != key(value) } else picked + value
    return this + (tag to now)
}

/** Whether an album passes the filters by [tags], [skip]'s left out. */
fun Filters.matcher(tags: List<String>, skip: String? = null): (Album) -> Boolean {
    val active = tags.filter { it != skip && !get(it).isNullOrEmpty() }.map { it to getValue(it).map(::key).toSet() }
    return { album -> active.all { (tag, picked) -> album.values(tag).any { key(it) in picked } } }
}

/** A value and how many albums have it. */
data class TagValue(val value: String, val count: Int)

/**
 * The values of [tag] on albums, each in its most common spelling: years
 * newest first, everything else A to Z, and None last. [picked] values are
 * there without albums, too.
 */
fun List<Album>.tagValues(tag: String, words: Comparator<String>, picked: List<String> = emptyList()): List<TagValue> {
    class Found(var count: Int = 0, val spellings: MutableMap<String, Int> = LinkedHashMap())

    val found = LinkedHashMap<String, Found>()
    for (album in this) {
        val values = album.values(tag)
        for (value in values) found.getOrPut(key(value), ::Found).spellings.merge(value, 1, Int::plus)
        for (key in values.map(::key).toSet()) found.getValue(key).count++
    }
    for (value in picked) found.getOrPut(key(value)) { Found(spellings = mutableMapOf(value to 0)) }
    val order = if (tag == "date") compareByDescending<TagValue> { it.value.toIntOrNull() } else compareBy(words) { it.value }
    return found.values
        .map { TagValue(it.spellings.maxBy { (_, times) -> times }.key, it.count) }
        .sortedWith(compareBy<TagValue> { it.value == NONE }.then(order))
}
