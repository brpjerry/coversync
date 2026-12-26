package io.github.brpjerry.coversync

import android.app.Application
import android.content.Context
import android.icu.text.Collator
import android.icu.text.RuleBasedCollator
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.snapshotFlow
import androidx.core.content.edit
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update

/** The albums that a search and filters leave, sorted. */
data class Shown(val catalog: Catalog, val sort: Choice?, val albums: List<Album>)

/** What there is to pick of a filter's tag. */
data class Values(val tag: Choice, val values: List<TagValue>)

/** Browses the phone's copy of the Library. */
class LibraryModel(app: Application) : AndroidViewModel(app) {
    private val library = (app as App).library
    private val prefs = app.getSharedPreferences("browse", Context.MODE_PRIVATE)

    val catalog = library.catalog
    val files = library.files
    val loaded = library.loaded
    val refreshedAt = library.refreshedAt
    val trouble = library.trouble

    val query = TextFieldState()
    private val _filters = MutableStateFlow<Filters>(emptyMap())
    private val sort = MutableStateFlow(prefs.getString(SORT, "album_artist"))
    private val tag = MutableStateFlow(prefs.getString(TAG, null))
    val filters: StateFlow<Filters> = _filters.asStateFlow()

    /** The album grid's columns, on a phone held upright. Wider windows have more in proportion. */
    private val _columns = MutableStateFlow(prefs.getFloat(COLUMNS, 2f))
    val columns: StateFlow<Float> = _columns.asStateFlow()

    /** Compares as the web UI does: case and accents don't count, and 9 comes before 10. */
    private val words = (Collator.getInstance() as RuleBasedCollator).run {
        strength = Collator.PRIMARY
        numericCollation = true
        freeze()
        Comparator<String> { a, b -> compare(a, b) }
    }

    private class Sorted(val catalog: Catalog, val by: Choice?, val albums: List<Album>, val texts: Map<String, String>)

    private val sorted = combine(catalog, sort) { catalog, sort ->
        val sorts = catalog?.appearance?.sorts ?: return@combine null
        val by = sorts.find { it.id == sort } ?: sorts.firstOrNull()
        Sorted(
            catalog, by,
            albums = by?.let { catalog.albums.sortedByTag(it.id, words) } ?: catalog.albums,
            texts = catalog.albums.associate { it.id to it.haystack() },
        )
    }.kept()

    private val searched = combine(sorted, snapshotFlow { query.text.toString() }) { sorted, query ->
        val finds = search(query)
        sorted?.let { it to if (finds == null) it.albums else it.albums.filter { album -> finds(it.texts.getValue(album.id)) } }
    }.kept()

    /** None until there's a catalog. */
    val shown: StateFlow<Shown?> = combine(searched, _filters) { searched, filters ->
        searched?.let { (sorted, albums) ->
            Shown(sorted.catalog, sorted.by, albums.filter(filters.matcher(sorted.catalog.appearance.filters.map { it.id })))
        }
    }.kept()

    /** Whether the first albums can be drawn, or there are none yet. */
    val ready: Boolean get() = loaded.value && (catalog.value == null || shown.value != null)

    /**
     * The values of the tag last looked at, or the first, on the albums the
     * other tags' filters leave: the counts say what picking one would show.
     */
    val values: StateFlow<Values?> = combine(searched, _filters, tag) { searched, filters, tag ->
        val (sorted, albums) = searched ?: return@combine null
        val tags = sorted.catalog.appearance.filters
        val here = tags.find { it.id == tag } ?: tags.firstOrNull() ?: return@combine null
        val left = albums.filter(filters.matcher(tags.map { it.id }, skip = here.id))
        Values(here, left.tagValues(here.id, words, filters[here.id].orEmpty()))
    }.kept()

    /** How many of each album's tracks are on the phone, by its id. */
    val here: StateFlow<Map<String, Int>> = combine(catalog, files) { catalog, files ->
        catalog?.albums.orEmpty().associate { album -> album.id to album.tracks.count { it.id in files.tracks } }
    }.flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.Eagerly, emptyMap())

    fun sortBy(id: String) {
        prefs.edit { putString(SORT, id) }
        sort.value = id
    }

    fun setColumns(columns: Float) {
        prefs.edit { putFloat(COLUMNS, columns) }
        _columns.value = columns
    }

    fun lookAt(tag: String) {
        prefs.edit { putString(TAG, tag) }
        this.tag.value = tag
    }

    fun toggle(tag: String, value: String) = _filters.update { it.toggled(tag, value) }

    fun clearFilters() {
        _filters.value = emptyMap()
    }

    /** Follows the server's changes, while the app is in sight. */
    suspend fun follow() = library.follow()

    private fun <T> Flow<T?>.kept(): StateFlow<T?> =
        flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.Eagerly, null)

    private companion object {
        const val SORT = "sort"
        const val TAG = "tag"
        const val COLUMNS = "columns"
    }
}
