package io.github.brpjerry.coversync.ui

import androidx.annotation.DrawableRes
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil3.compose.AsyncImage
import coil3.request.ImageRequest
import coil3.size.Size as ImageSize
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.App
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.cover
import io.github.brpjerry.coversync.largeCover

/** The web UI's outline of what can be pressed. */
val edge: BorderStroke
    @Composable get() = BorderStroke(1.dp, MaterialTheme.colorScheme.onSurface.copy(alpha = 0.10f))

/** The size of an icon beside text, which grows with it. */
val Int.withText: Dp
    @Composable get() = with(LocalDensity.current) { sp.toDp() }

@Composable
fun RoundButton(
    @DrawableRes icon: Int,
    description: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    color: Color = MaterialTheme.colorScheme.surfaceContainer,
    contentColor: Color = MaterialTheme.colorScheme.onSurface,
    border: BorderStroke? = edge,
) = Surface(onClick, modifier.size(48.dp), shape = CircleShape, color = color, contentColor = contentColor, border = border) {
    Box(contentAlignment = Alignment.Center) { Icon(painterResource(icon), description, Modifier.size(22.dp)) }
}

/** Something needs a look. */
@Composable
fun Dot(modifier: Modifier = Modifier) = Box(modifier.size(12.dp).background(warning, CircleShape))

/** A rounded button with a word or two. */
@Composable
fun Pill(onClick: () -> Unit, modifier: Modifier = Modifier, on: Boolean = false, content: @Composable RowScope.() -> Unit) = Surface(
    onClick,
    modifier,
    shape = CircleShape,
    color = if (on) MaterialTheme.colorScheme.primary.copy(alpha = 0.16f) else MaterialTheme.colorScheme.surfaceContainer,
    border = if (on) BorderStroke(1.dp, MaterialTheme.colorScheme.primary.copy(alpha = 0.45f)) else edge,
) {
    Row(
        Modifier.defaultMinSize(minHeight = 40.dp).padding(horizontal = 14.dp, vertical = 8.dp),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
        content,
    )
}

@Composable
fun PillText(text: String, modifier: Modifier = Modifier) = Text(
    text, modifier,
    fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis,
)

@Composable
fun IconText(@DrawableRes icon: Int, text: String) {
    Icon(painterResource(icon), null, Modifier.size(20.dp))
    Spacer(Modifier.width(8.dp))
    Text(text)
}

@Composable
fun Confirm(title: String, text: String, action: String, onDismiss: () -> Unit, onConfirm: () -> Unit) = AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(title) },
    text = { Text(text) },
    confirmButton = {
        TextButton({
            onDismiss()
            onConfirm()
        }) { Text(action) }
    },
    dismissButton = { TextButton(onDismiss) { Text("Cancel") } },
)

/** Fills a page that has nothing to show, and says why. */
@Composable
fun Message(title: String, text: String, modifier: Modifier = Modifier, action: @Composable () -> Unit = {}) = Column(
    modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 72.dp),
    Arrangement.spacedBy(8.dp),
    Alignment.CenterHorizontally,
) {
    Text(title, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
    action()
}

/** A rounded field to search in, as [hint] says. */
@Composable
fun SearchField(query: TextFieldState, hint: String, modifier: Modifier = Modifier) = Surface(
    modifier.height(48.dp),
    shape = CircleShape,
    color = MaterialTheme.colorScheme.surfaceContainer,
    border = edge,
) {
    val focus = LocalFocusManager.current
    BasicTextField(
        query,
        Modifier.semantics { contentDescription = hint },
        textStyle = LocalTextStyle.current.merge(fontSize = 16.sp, color = MaterialTheme.colorScheme.onSurface),
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Search),
        onKeyboardAction = { focus.clearFocus() },
        lineLimits = TextFieldLineLimits.SingleLine,
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        decorator = { field ->
            Row(
                Modifier.padding(start = 16.dp, end = if (query.text.isEmpty()) 16.dp else 0.dp),
                Arrangement.spacedBy(12.dp),
                Alignment.CenterVertically,
            ) {
                Icon(painterResource(R.drawable.ic_search), null, Modifier.size(20.dp), MaterialTheme.colorScheme.outline)
                Box(Modifier.weight(1f)) {
                    if (query.text.isEmpty()) {
                        Text(
                            hint, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            color = MaterialTheme.colorScheme.outline,
                        )
                    }
                    field()
                }
                if (query.text.isNotEmpty()) {
                    IconButton({ query.clearText() }) {
                        Icon(painterResource(R.drawable.ic_close), "Clear search", Modifier.size(20.dp))
                    }
                }
            }
        },
    )
}

/** An album's cover, or a disc on its color. */
@Composable
fun CoverImage(album: Album, modifier: Modifier = Modifier, corner: Dp, large: Boolean = false) {
    val tones = tones(album.color)
    val shape = RoundedCornerShape(corner)
    var missing by remember(album.coverVersion) { mutableStateOf(album.coverVersion == null) }
    Box(modifier.aspectRatio(1f).clip(shape).background(tones.shade), Alignment.Center) {
        if (missing) {
            Icon(painterResource(R.drawable.ic_disc), null, Modifier.fillMaxSize(0.28f), tint = tones.accent.copy(alpha = 0.5f))
        }
        album.cover()?.let {
            // At its own size, so the grid and the page show the same picture from memory.
            val small = ImageRequest.Builder(LocalContext.current).data(it).size(ImageSize.ORIGINAL).build()
            AsyncImage(small, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop, onError = { missing = true })
        }
        if (large) {
            val library = (LocalContext.current.applicationContext as App).library
            // Read again after a sync that brought something.
            val files by library.files.collectAsStateWithLifecycle()
            remember(album, files) { album.largeCover(library) }?.let {
                // Over the small one, which is there at once.
                AsyncImage(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop, onSuccess = { missing = false })
            }
        }
        Box(Modifier.fillMaxSize().border(1.dp, Color.White.copy(alpha = 0.07f), shape))
    }
}

/**
 * How much of an album is on the phone: a cloud while nothing is, then a ring
 * that closes as its tracks arrive.
 */
@Composable
fun HereMark(here: Int, of: Int, color: Color, modifier: Modifier = Modifier) {
    if (here == 0) {
        Icon(painterResource(R.drawable.ic_cloud), null, modifier, tint = color)
        return
    }
    Canvas(modifier.padding(1.5.dp)) {
        val stroke = Stroke(size.minDimension * 0.17f, cap = StrokeCap.Round)
        val inset = stroke.width / 2
        val arc = Size(size.width - stroke.width, size.height - stroke.width)
        drawArc(color.copy(alpha = 0.3f), 0f, 360f, false, Offset(inset, inset), arc, style = stroke)
        drawArc(color, -90f, 360f * here / of, false, Offset(inset, inset), arc, style = stroke)
    }
}

/** In words, for the album's page and for who can't see the mark. */
fun hereWords(here: Int, of: Int): String = if (here == 0) "Not on this phone yet" else "$here of $of tracks on this phone"

@Composable
fun HereBadge(here: Int, of: Int, modifier: Modifier = Modifier, size: Dp) = Box(
    modifier.size(size).background(Color.Black.copy(alpha = 0.75f), CircleShape)
        .semantics { contentDescription = hereWords(here, of) },
    Alignment.Center,
) {
    HereMark(here, of, Color.White, Modifier.size(size * 0.6f))
}

/** For a list whose rows can be tapped: a finger that moves sideways over one doesn't tap it. */
@Composable
fun Modifier.sidewaysIsNoTap() = draggable(rememberDraggableState {}, Orientation.Horizontal)
