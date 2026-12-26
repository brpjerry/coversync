package io.github.brpjerry.coversync

// An album's tracklist, and what its numbering says it lacks, as the web UI
// has them (its incomplete.ts).

/** "7", or "7–9" for a run. */
fun span(from: Int, to: Int): String = if (from == to) "$from" else "$from–$to"

/** "a", "a and b", "a, b and c". */
private fun listed(items: List<String>) =
    if (items.size < 2) items.joinToString() else "${items.dropLast(1).joinToString()} and ${items.last()}"

private fun trackWord(n: Int) = if (n == 1) "track" else "tracks"

/** "Missing tracks 4 and 7–9", or with several discs "Missing disc 1 track 4 and disc 3". */
fun Incomplete.words(): String {
    // Gaps on no disc come first, as disc 0.
    val gaps = tracks.groupBy { it.disc }.map { (disc, gaps) ->
        val numbers = "${trackWord(gaps.sumOf { it.to - it.from + 1 })} ${listed(gaps.map { span(it.from, it.to) })}"
        (disc ?: 0) to if (disc == null) numbers else "disc $disc $numbers"
    }
    val parts = (gaps + discs.map { it to "disc $it" }).sortedBy { it.first }.map { it.second }
    return "Missing ${listed(parts + listOfNotNull(unplacedWords()))}"
}

/** Tracks that an album-wide total asks for beyond the gaps. */
fun Incomplete.unplacedWords(): String? {
    if (unplaced == 0) return null
    val more = if (tracks.isEmpty() && discs.isEmpty()) "" else " more"
    return "at least $unplaced$more ${trackWord(unplaced)} (disc not specified)"
}

/** A row of a tracklist: one of its tracks, or a run of missing ones. */
sealed interface Entry {
    data class Song(val track: Track, val number: Int) : Entry
    data class Missing(val from: Int, val to: Int) : Entry
}

/** A disc of a tracklist, or a place between discs. A missing disc has no rows. */
data class Disc(
    /** The disc's number, or halfway past the disc before. */
    val place: Double,
    val label: String,
    val rows: List<Entry>,
)

private fun disc(number: Int, rows: List<Entry> = emptyList()) = Disc(number.toDouble(), "Disc $number", rows)

/** The album's tracks disc by disc, with the missing ones where they belong. */
fun Album.discs(): List<Disc> {
    // Disc 0 is no disc, as the server sorts it.
    val discs = tracks.withIndex().groupBy({ it.value.disc?.takeIf { d -> d > 0 } ?: 1 }) { (i, track) ->
        Entry.Song(track, track.number ?: (i + 1))
    }
    val found = sortedMapOf<Double, Disc>()
    for ((number, songs) in discs) found[number.toDouble()] = disc(number, songs)
    for (gap in incomplete?.tracks.orEmpty()) {
        val place = if (gap.disc == null) placeOf(gap, discs) else disc(gap.disc)
        val here = found[place.place] ?: place
        // Before the first track numbered after it.
        val at = here.rows.indexOfFirst { it is Entry.Song && (it.track.number ?: 0) > gap.to }
        val rows = here.rows.toMutableList().apply { add(if (at < 0) size else at, Entry.Missing(gap.from, gap.to)) }
        found[place.place] = here.copy(rows = rows)
    }
    for (number in incomplete?.discs.orEmpty()) found.putIfAbsent(number.toDouble(), disc(number))
    return found.values.toList()
}

/**
 * Where a gap with no disc of its own goes, on an album numbered straight
 * through its discs: on the disc whose tracks surround it, on disc 1 before
 * its tracks, or on the last disc after its tracks if the disc total says
 * it's the last. Else the tags don't say which disc it's on, so it goes
 * between two.
 */
private fun placeOf(gap: Gap, discs: Map<Int, List<Entry.Song>>): Disc {
    if (discs.size < 2) return disc(discs.keys.firstOrNull() ?: 1)
    val numbers = discs.mapValues { (_, songs) -> songs.map { it.track.number ?: 0 } }.entries
    numbers.find { (_, n) -> n.any { it < gap.from } && n.any { it > gap.to } }?.let { return disc(it.key) }
    val before = numbers.findLast { (_, n) -> n.all { it < gap.from } }?.key
    val after = numbers.find { (_, n) -> n.all { it > gap.to } }?.key
    if (before != null) {
        if (after != null) return Disc(before + 0.5, "Between discs $before and $after", emptyList())
        val last = discs.values.flatten().mapNotNull { it.track.discs }.filter { it <= 999 }.maxOrNull()
        return if (last == before) disc(before) else Disc(before + 0.5, "After disc $before", emptyList())
    }
    val next = after ?: discs.keys.first()
    return if (next == 1) disc(1) else Disc(next - 0.5, "Before disc $next", emptyList())
}
