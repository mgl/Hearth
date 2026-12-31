package app.hearth

import android.text.format.DateFormat
import android.text.format.DateUtils
import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import app.hearth.core.Call
import app.hearth.core.Conversation
import app.hearth.core.Home
import app.hearth.core.Message
import app.hearth.core.Quote
import app.hearth.core.Room
import app.hearth.core.Status
import java.util.Date

@Composable
fun ConversationScreen(session: Session, c: Conversation, place: Place, home: Home) {
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val seen = lifecycle.isAtLeast(Lifecycle.State.RESUMED)
    // `at` too: a message that comes while the ones before it are marked as read
    // can leave the count as it was
    LaunchedEffect(c.id, c.unread, c.at, seen) {
        if (seen && c.unread > 0u) session.read(c.id)
    }
    var reply by remember(place) { mutableStateOf<Message?>(null) }
    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.padding(4.dp, 6.dp),
            Arrangement.spacedBy(8.dp),
            Alignment.CenterVertically,
        ) {
            IconButton(session::leave) { Icon(painterResource(R.drawable.back), stringResource(R.string.back)) }
            Face(session, c, 36.dp)
            Text(
                c.title,
                Modifier.weight(1f),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (c.accepted && home.inCall?.conversation != c.id) {
                val microphone = withMicrophone(session)
                if (c.channels.isEmpty()) {
                    IconButton({ microphone { session.call(c.id) } }) {
                        Icon(painterResource(R.drawable.phone), stringResource(R.string.call_them))
                    }
                } else {
                    Rooms(c.rooms) { room -> microphone { session.enter(c.id, room) } }
                }
            }
        }
        ConnectionBar(home.connection)
        if (c.channels.size > 1) {
            Row(
                Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp),
                Arrangement.spacedBy(8.dp),
            ) {
                for (channel in c.channels) {
                    val name = channel.name
                    FilterChip(name == place.channel, { session.open(c, name) }, { Text("#$name") })
                }
            }
        }
        Messages(session.messages, c.channels.isNotEmpty(), Modifier.weight(1f)) { reply = it }
        val channel = c.channels.find { it.name == place.channel }
        if (c.accepted && channel?.writable == false) {
            Text(
                stringResource(R.string.read_only),
                Modifier.fillMaxWidth().padding(16.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        } else if (c.accepted) {
            Composer(place, reply, { reply = null }) {
                session.send(it, reply)
                reply = null
            }
        }
    }
}

/** The voice rooms of a group: a menu, unless there is but one. */
@Composable
private fun Rooms(rooms: List<Room>, enter: (String) -> Unit) {
    if (rooms.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    // how many talk there already
    val talking = rooms.sumOf { it.talking }
    if (talking > 0u) Text("$talking", color = MaterialTheme.colorScheme.primary)
    Box {
        IconButton({ rooms.singleOrNull()?.let { enter(it.name) } ?: run { open = true } }) {
            Icon(painterResource(R.drawable.phone), stringResource(R.string.join_voice))
        }
        DropdownMenu(open, { open = false }) {
            for (room in rooms) {
                DropdownMenuItem(
                    { Text(room.name) },
                    {
                        open = false
                        enter(room.name)
                    },
                    trailingIcon = { if (room.talking > 0u) Text("${room.talking}") },
                )
            }
        }
    }
}

@Composable
private fun Messages(
    all: List<Message>,
    group: Boolean,
    modifier: Modifier,
    onReply: (Message) -> Unit,
) {
    val list = rememberLazyListState()
    val last = all.lastOrNull()
    LaunchedEffect(last?.id) {
        // follow the conversation, unless the user reads further up
        if (last?.mine == true || list.firstVisibleItemIndex <= 1) list.scrollToItem(0)
    }
    LazyColumn(modifier.fillMaxWidth(), list, reverseLayout = true) {
        itemsIndexed(all.asReversed(), key = { _, m -> m.id }) { i, m ->
            val before = all.getOrNull(all.lastIndex - i - 1)
            Column {
                if (before == null || day(before) != day(m)) {
                    Text(
                        DateUtils.formatDateTime(LocalContext.current, m.at.toLong(), DateUtils.FORMAT_SHOW_DATE),
                        Modifier.fillMaxWidth().padding(12.dp),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                    )
                }
                Bubble(m, group && !m.mine && before?.author != m.author) { onReply(m) }
            }
        }
    }
}

private fun day(m: Message) = DateFormat.format("yyyyMMdd", m.at.toLong()).toString()

@Composable
private fun Bubble(m: Message, named: Boolean, onReply: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val quiet = if (m.mine) colors.onPrimaryContainer.copy(alpha = 0.7f) else colors.onSurfaceVariant
    Box(
        Modifier.fillMaxWidth().padding(12.dp, 2.dp),
        if (m.mine) Alignment.CenterEnd else Alignment.CenterStart,
    ) {
        Column(
            Modifier.widthIn(max = 320.dp)
                .background(
                    if (m.mine) colors.primaryContainer else colors.surfaceContainerHigh,
                    RoundedCornerShape(16.dp),
                )
                .combinedClickable(onLongClickLabel = stringResource(R.string.reply), onLongClick = onReply, onClick = {})
                .padding(12.dp, 8.dp),
            Arrangement.spacedBy(2.dp),
        ) {
            if (named) {
                Text(m.author, style = MaterialTheme.typography.labelLarge, color = colors.primary)
            }
            if (m.forwarded) {
                Text(stringResource(R.string.forwarded), style = MaterialTheme.typography.labelSmall, color = quiet)
            }
            m.reply?.let { Quoted(it) }
            m.file?.let {
                val size = Formatter.formatShortFileSize(LocalContext.current, it.size.toLong())
                Text(
                    it.durationMs?.let { ms -> stringResource(R.string.voice_message, length(ms / 1000u)) }
                        ?: "${it.name} ($size)",
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    stringResource(R.string.open_on_computer),
                    style = MaterialTheme.typography.labelSmall,
                    color = quiet,
                )
            }
            when (val call = m.call) {
                is Call.Missed -> Text(stringResource(R.string.missed_call))
                is Call.Declined -> Text(stringResource(R.string.declined_call))
                is Call.Ended -> Text(stringResource(R.string.call, length(call.secs)))
                null -> MessageText(m.blocks)
            }
            m.preview?.let { PreviewCard(it) }
            if (m.reactions.isNotEmpty()) {
                Text(m.reactions.joinToString("  ") { "${it.emoji} ${it.count}" })
            }
            val time = DateFormat.getTimeFormat(LocalContext.current).format(Date(m.at.toLong()))
            val state =
                when {
                    m.status == Status.FAILED -> stringResource(R.string.not_sent)
                    m.mine && m.status == Status.PENDING -> stringResource(R.string.sending)
                    m.edited -> stringResource(R.string.edited)
                    else -> null
                }
            Text(
                listOfNotNull(time, state).joinToString(" · "),
                Modifier.align(Alignment.End),
                style = MaterialTheme.typography.labelSmall,
                color = if (m.status == Status.FAILED) colors.error else quiet,
            )
        }
    }
}

private fun length(secs: UInt) = DateUtils.formatElapsedTime(secs.toLong())

@Composable
private fun Quoted(q: Quote) {
    Column(Modifier.padding(bottom = 4.dp)) {
        val quiet = MaterialTheme.colorScheme.onSurfaceVariant
        if (q.author.isNotEmpty()) {
            Text(q.author, style = MaterialTheme.typography.labelMedium, color = quiet)
        }
        Text(
            q.text,
            style = MaterialTheme.typography.bodySmall,
            color = quiet,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun Composer(place: Place, reply: Message?, onForget: () -> Unit, onSend: (String) -> Unit) {
    var text by rememberSaveable(place.conversation, place.channel) { mutableStateOf("") }
    Column(Modifier.background(MaterialTheme.colorScheme.surfaceContainer)) {
        if (reply != null) {
            Row(Modifier.padding(start = 16.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f)) { Quoted(Quote(reply.author, reply.body)) }
                IconButton(onForget) { Icon(painterResource(R.drawable.close), stringResource(R.string.do_not_reply)) }
            }
        }
        Row(Modifier.padding(12.dp, 8.dp), verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(
                text,
                { text = it },
                Modifier.weight(1f),
                placeholder = { Text(stringResource(R.string.message)) },
                maxLines = 5,
                shape = RoundedCornerShape(24.dp),
            )
            IconButton(
                {
                    onSend(text)
                    text = ""
                },
                enabled = text.isNotBlank(),
            ) {
                Icon(
                    painterResource(R.drawable.send),
                    stringResource(R.string.send),
                    tint = MaterialTheme.colorScheme.primary,
                )
            }
        }
    }
}
