package app.hearth

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import app.hearth.core.Block
import app.hearth.core.BlockKind
import app.hearth.core.Passage
import app.hearth.core.Preview

/** What was written, with its form. */
@Composable
fun MessageText(blocks: List<Block>) {
    for (b in blocks) {
        when (b.kind) {
            BlockKind.TEXT -> Passages(b.passages)
            BlockKind.QUOTE ->
                Row(Modifier.height(IntrinsicSize.Min)) {
                    Box(Modifier.width(3.dp).fillMaxHeight().background(MaterialTheme.colorScheme.outline))
                    Box(Modifier.padding(start = 8.dp)) { Passages(b.passages) }
                }
            BlockKind.CODE ->
                Text(
                    b.passages.joinToString("") { it.text },
                    Modifier.fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(MaterialTheme.colorScheme.surfaceContainerLowest)
                        .horizontalScroll(rememberScrollState())
                        .padding(8.dp),
                    color = MaterialTheme.colorScheme.onSurface,
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    softWrap = false,
                )
        }
    }
}

@Composable
private fun Passages(all: List<Passage>) {
    // a touch uncovers all that is hidden there
    var uncovered by rememberSaveable { mutableStateOf(false) }
    val uris = LocalUriHandler.current
    val code = SpanStyle(fontFamily = FontFamily.Monospace)
    val underlined = TextLinkStyles(SpanStyle(textDecoration = TextDecoration.Underline))
    Text(
        buildAnnotatedString {
            for (p in all) {
                val style =
                    SpanStyle(
                        fontWeight = if (p.bold) FontWeight.Bold else null,
                        fontStyle = if (p.italic) FontStyle.Italic else null,
                        textDecoration = if (p.struck) TextDecoration.LineThrough else null,
                    )
                val link = p.link
                withStyle(if (p.code) style.merge(code) else style) {
                    if (p.hidden && !uncovered) {
                        withLink(LinkAnnotation.Clickable("hidden") { uncovered = true }) { append(covered(p.text)) }
                    } else if (link != null) {
                        withLink(LinkAnnotation.Clickable(link, underlined) { uris.open(link) }) { append(p.text) }
                    } else {
                        append(p.text)
                    }
                }
            }
        }
    )
}

private fun covered(text: String) = text.replace(Regex("\\S"), "■")

private fun UriHandler.open(link: String) {
    try {
        openUri(link)
    } catch (_: IllegalArgumentException) {
        // nothing opens it
    }
}

/** The web page that a message links to. */
@Composable
fun PreviewCard(p: Preview) {
    val uris = LocalUriHandler.current
    Column(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(MaterialTheme.colorScheme.surfaceContainerLowest)
            .clickable { uris.open(p.url) }
            .padding(8.dp)
    ) {
        Text(
            p.title,
            color = MaterialTheme.colorScheme.onSurface,
            fontWeight = FontWeight.Medium,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (p.text.isNotEmpty()) {
            Text(
                p.text,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
