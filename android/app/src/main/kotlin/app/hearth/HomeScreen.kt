package app.hearth

import android.graphics.BitmapFactory
import android.text.format.DateFormat
import android.text.format.DateUtils
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Badge
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.hearth.core.Conversation
import app.hearth.core.Home
import java.util.Date
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@Composable
fun HomeScreen(session: Session, waking: Waking, home: Home) {
    var choosing by rememberSaveable { mutableStateOf(false) }
    if (choosing) NotificationsDialog(waking) { choosing = false }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(16.dp, 4.dp, 4.dp, 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(
                "Hearth",
                Modifier.weight(1f),
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold,
            )
            IconButton({ choosing = true }) {
                val icon = if (waking.on == true) R.drawable.bell else R.drawable.bell_off
                Icon(painterResource(icon), stringResource(R.string.notifications))
            }
        }
        ConnectionBar(home.connection)
        if (waking.on == null) NotificationsOffer(waking)
        if (home.conversations.isEmpty()) {
            Box(Modifier.fillMaxSize().padding(32.dp), Alignment.Center) {
                Text(
                    "No conversations yet. Add a contact on your computer.",
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        LazyColumn(Modifier.fillMaxSize()) {
            items(home.conversations, key = { it.id }) {
                Row(session, it, Modifier.animateItem()) { session.open(it) }
            }
        }
    }
}

@Composable
private fun Row(session: Session, c: Conversation, modifier: Modifier, onClick: () -> Unit) {
    val quiet = MaterialTheme.colorScheme.onSurfaceVariant
    Row(
        modifier.fillMaxWidth().clickable(onClick = onClick).padding(16.dp, 10.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Face(session, c, 48.dp)
        Column(Modifier.weight(1f)) {
            Text(
                c.title,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = if (c.unread > 0u) FontWeight.Bold else null,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                if (c.accepted) c.preview else "Wants to reach you: answer on your computer",
                color = quiet,
                style = MaterialTheme.typography.bodyMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            c.at?.let {
                Text(shortDate(it.toLong()), color = quiet, style = MaterialTheme.typography.labelSmall)
            }
            if (c.unread > 0u) {
                Badge(
                    containerColor = if (c.muted) quiet else MaterialTheme.colorScheme.primary,
                    contentColor = MaterialTheme.colorScheme.background,
                ) {
                    Text("${c.unread}")
                }
            }
        }
    }
}

/** The time for today, else the day. */
@Composable
private fun shortDate(at: Long): String {
    val context = LocalContext.current
    return when {
        DateUtils.isToday(at) -> DateFormat.getTimeFormat(context).format(Date(at))
        else -> DateUtils.formatDateTime(context, at, DateUtils.FORMAT_ABBREV_ALL)
    }
}

/** The picture of a conversation, or the start of its name. */
@Composable
fun Face(session: Session, c: Conversation, size: Dp) {
    val picture by
        produceState<ImageBitmap?>(null, c.id, c.hasPicture) {
            val bytes = if (c.hasPicture) session.picture(c.id) else null
            value =
                withContext(Dispatchers.Default) {
                    bytes?.let { BitmapFactory.decodeByteArray(it, 0, it.size)?.asImageBitmap() }
                }
        }
    val shape = Modifier.size(size).clip(CircleShape)
    when (val p = picture) {
        null ->
            Box(shape.background(color(c.id)), Alignment.Center) {
                val start = c.title.take(c.title.offsetByCodePoints(0, minOf(1, c.title.length)))
                Text(start.uppercase(), color = Color.White, fontWeight = FontWeight.SemiBold)
            }
        else -> Image(p, null, shape, contentScale = ContentScale.Crop)
    }
}

/** Always the same for the same name or ID. */
fun color(of: String) = Color.hsl((of.hashCode().mod(360)).toFloat(), 0.45f, 0.42f)
