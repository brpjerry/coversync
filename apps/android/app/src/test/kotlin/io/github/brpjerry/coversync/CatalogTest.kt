package io.github.brpjerry.coversync

import org.junit.Assert.assertEquals
import org.junit.Test

class CatalogTest {
    // As the server's sync/catalog.rs writes it. Bugs caught: 0, False positives: 0
    @Test
    fun theServersCatalogIsRead() {
        val catalog = json.decodeFromString<Catalog>(
            """
            {"appearance": {
              "sorts": [{"id": "album_artist", "label": "Album artist"}], "filters": [{"id": "attention", "label": "Needs attention"}],
              "cover_size": 176},
             "albums": [
              {"id": "a1", "title": "Full", "artist": "Someone", "year": 2022, "genre": "Pop", "track_count": 1, "duration_ms": 234773,
               "color": "#153757", "has_cover": true, "cover_version": "ee5b", "added_at": 1797101415, "format": "FLAC",
               "collection": "library", "sort_values": {"label": "Own"}, "filter_values": {"attention": ["Genre"], "label": []},
               "attention": {"missing": ["genre"], "later": 1},
               "incomplete": {"tracks": [{"disc": 1, "from": 2, "to": 3}, {"from": 5, "to": 5}], "discs": [2]},
               "tracks": [{"id": -3849467518255119, "title": "One", "artist": "Someone", "track_no": 3, "disc_no": 1, "disc_total": 2,
                 "duration_ms": 234773, "format": "FLAC", "sample_rate": 44100, "bit_depth": 16, "bitrate": 928}]},
              {"id": "b2", "title": "Bare", "artist": "", "year": null, "genre": null, "track_count": 0, "duration_ms": 0,
               "color": null, "has_cover": false, "cover_version": null, "added_at": 0, "format": "MP3", "collection": "library",
               "tracks": [{"id": 7, "title": "", "artist": "", "track_no": null, "disc_no": null, "disc_total": null,
                 "duration_ms": 0, "format": "MP3", "sample_rate": null, "bit_depth": null, "bitrate": null}]}]}
            """,
        )
        assertEquals(listOf(Choice("attention", "Needs attention")), catalog.appearance.filters)
        val (full, bare) = catalog.albums
        assertEquals("ee5b", full.coverVersion)
        assertEquals(mapOf("label" to "Own"), full.sortValues)
        assertEquals(mapOf("attention" to listOf("Genre"), "label" to emptyList()), full.filterValues)
        assertEquals(Incomplete(listOf(Gap(1, 2, 3), Gap(null, 5, 5)), listOf(2)), full.incomplete)
        val track = full.tracks.single()
        assertEquals(-3849467518255119, track.id)
        assertEquals(Triple(3, 1, 2), Triple(track.number, track.disc, track.discs))
        assertEquals("FLAC · 16/44.1", track.quality())
        assertEquals(Triple(null, null, null), Triple(bare.year, bare.coverVersion, bare.attention))
        assertEquals("MP3", bare.tracks.single().quality())
    }
}
