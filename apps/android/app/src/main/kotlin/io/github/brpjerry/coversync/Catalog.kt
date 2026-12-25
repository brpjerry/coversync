package io.github.brpjerry.coversync

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

/** The server's `GET catalog`: the Library's albums, and how its web UI browses them. */
@Serializable
data class Catalog(val appearance: Appearance, val albums: List<Album>)

/** The sorts and filters picked in Appearance, in order, and the size of its covers. */
@Serializable
data class Appearance(
    val sorts: List<Choice>,
    val filters: List<Choice>,
    @SerialName("cover_size") val coverSize: Int,
)

@Serializable
data class Choice(val id: String, val label: String)

@Serializable
data class Album(
    val id: String,
    val title: String,
    val artist: String,
    val year: Int? = null,
    val genre: String? = null,
    @SerialName("duration_ms") val duration: Long,
    /** The cover's main color, `#rrggbb`. */
    val color: String? = null,
    /** Changes with the cover. None without one. */
    @SerialName("cover_version") val coverVersion: String? = null,
    @SerialName("added_at") val addedAt: Long,
    val format: String,
    /** Album-wide values for sorts beyond the built-in fields. */
    @SerialName("sort_values") val sortValues: Map<String, String> = emptyMap(),
    /** Every value of each filter's tag on any track, empty for none. */
    @SerialName("filter_values") val filterValues: Map<String, List<String>> = emptyMap(),
    val attention: Attention? = null,
    val incomplete: Incomplete? = null,
    val tracks: List<Track>,
)

/** Tags that tracks lack and the Library's rules need. */
@Serializable
data class Attention(val missing: List<String>)

/** What an album's own numbering says it lacks. */
@Serializable
data class Incomplete(
    val tracks: List<Gap> = emptyList(),
    val discs: List<Int> = emptyList(),
    /** At least this many more tracks, on no disc in particular. */
    val unplaced: Int = 0,
)

/** A run of missing track numbers, on a disc if the album has several that each start at 1. */
@Serializable
data class Gap(val disc: Int? = null, val from: Int, val to: Int)

@Serializable
data class Track(
    val id: Long,
    val title: String,
    val artist: String,
    @SerialName("track_no") val number: Int? = null,
    @SerialName("disc_no") val disc: Int? = null,
    @SerialName("disc_total") val discs: Int? = null,
    @SerialName("duration_ms") val duration: Long,
    val format: String,
    @SerialName("sample_rate") val sampleRate: Int? = null,
    @SerialName("bit_depth") val bitDepth: Int? = null,
    val bitrate: Int? = null,
)
