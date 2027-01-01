package app.hearth

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.hearth.core.Account
import app.hearth.core.Change
import app.hearth.core.Client
import app.hearth.core.Connection
import app.hearth.core.Conversation
import app.hearth.core.Home
import app.hearth.core.JoinException
import app.hearth.core.Message
import app.hearth.core.Ringing
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** What is open: a conversation, and in a group one of its channels. */
data class Place(val conversation: String, val channel: String?)

/** What the phone does about the profile besides showing it. */
interface Outside {
    fun alert(alert: Change.Alert)

    fun ringing(call: Ringing)

    fun ringingOver(call: String)

    /** A call starts, or goes through another speaker, or ends. */
    fun inCall(on: Boolean)

    /** The conversations that still have something unread. */
    fun unread(conversations: Set<String>)

    /** What the relay signs with when it wakes this phone, if it can. */
    fun wakeKey(key: ByteArray?)

    fun notWoken()
}

/** How long the relay may take to answer a phone that wakes up. */
private const val ANSWERS = 30_000L
/** What waited there comes within this time. */
private const val COMES = 10_000L

/**
 * The profile, and what the screens show of it. Used from the main thread;
 * the core works on others.
 */
class Session(
    private val dir: File,
    private val phone: String,
    private val outside: Outside,
    private val key: () -> String,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    /** One call at a time, in order. */
    private val core = Dispatchers.IO.limitedParallelism(1)
    private var client: Client? = null
    private val connected = MutableStateFlow(false)

    var home by mutableStateOf<Home?>(null)
        private set

    var place by mutableStateOf<Place?>(null)
        private set

    /** Those of [place], oldest first. */
    var messages by mutableStateOf(emptyList<Message>())
        private set

    /** Something to tell the user, until they have seen it. */
    var error by mutableStateOf<String?>(null)

    /** What was scanned or pasted is not the code of a device: as [error]. */
    var notACode by mutableStateOf(false)

    /** The profile does not open, and why. */
    var failure by mutableStateOf<String?>(null)
        private set

    init {
        scope.launch {
            try {
                // joining an identity replaces the profile
                do {
                    val again = follow(withContext(core) { Client.open(dir.path, key()) })
                } while (again)
            } catch (e: Exception) {
                failure = e.message ?: e.toString()
            }
        }
    }

    /** Until the client stops. Whether to open the profile again. */
    private suspend fun follow(c: Client): Boolean {
        client = c
        while (true) {
            when (val change = c.next()) {
                is Change.Home -> show(c)
                is Change.Messages -> {
                    show(c)
                    if (change.conversation == place?.conversation) load()
                }
                is Change.Error -> error = change.text
                is Change.Alert -> outside.alert(change)
                is Change.Rings -> {
                    show(c)
                    outside.ringing(change.ringing)
                }
                is Change.RingingOver -> {
                    show(c)
                    outside.ringingOver(change.call)
                }
                is Change.Waking -> outside.wakeKey(withContext(core) { c.wakeKey() })
                is Change.NotWoken -> outside.notWoken()
                is Change.Joined, null -> {
                    client = null
                    withContext(core) {
                        c.stop()
                        c.close()
                    }
                    return change != null
                }
            }
        }
    }

    private suspend fun show(c: Client) {
        val now = withContext(core) { c.home() }
        val first = home == null
        val called = home?.inCall != null
        home = now
        if ((now.inCall != null) != called) {
            loud = false
            outside.inCall(now.inCall != null)
        }
        connected.value = now.connection is Connection.Connected
        // that of a notification, tapped before the profile was open
        if (first) load()
        if (now.account == Account.JOINED) {
            outside.unread(now.conversations.filter { it.unread > 0u }.map { it.id }.toSet())
        }
    }

    private suspend fun load() {
        val at = place ?: return
        val c = client ?: return
        val all = withContext(core) { c.messages(at.conversation, at.channel) }
        // another one may have been opened meanwhile
        if (place == at) messages = all
    }

    private fun tell(what: (Client) -> Unit) {
        val c = client ?: return
        scope.launch(core) { what(c) }
    }

    fun open(c: Conversation, channel: String? = c.channels.firstOrNull()?.name) =
        open(Place(c.id, channel))

    fun open(at: Place) {
        place = at
        messages = emptyList()
        scope.launch { load() }
    }

    fun leave() {
        place = null
        messages = emptyList()
    }

    fun send(text: String, reply: Message?) {
        val at = place ?: return
        tell { it.sendText(at.conversation, at.channel, text, reply?.id) }
    }

    fun read(conversation: String) = tell { it.markRead(conversation) }

    /** A call that the user answers from its notification. */
    var answering by mutableStateOf<String?>(null)

    /** The call goes through the loudspeaker. */
    var loud by mutableStateOf(false)
        private set

    fun speakLoud(loud: Boolean) {
        this.loud = loud
        if (home?.inCall != null) outside.inCall(true)
    }

    fun call(conversation: String) = tell { it.call(conversation) }

    /** A voice room of a group. */
    fun enter(conversation: String, room: String) = tell { it.enter(conversation, room) }

    fun answer(call: String) {
        outside.ringingOver(call)
        tell { it.answer(call) }
    }

    fun decline(call: String) {
        outside.ringingOver(call)
        tell { it.decline(call) }
    }

    fun hangUp() = tell { it.hangUp() }

    fun mute(muted: Boolean) = tell { it.mute(muted) }

    fun reconnect() = tell { it.reconnect() }

    /** Until what waited at the relay has come, or it does not answer. */
    suspend fun fetch() {
        withTimeoutOrNull(ANSWERS) { connected.first { it } } ?: return
        delay(COMES)
    }

    fun wakeAt(url: String, key: ByteArray, auth: ByteArray) = tell { it.wakeAt(url, key, auth) }

    fun neverWake() = tell { it.neverWake() }

    fun join(code: String) {
        error = null
        tell {
            try {
                it.join(code, phone)
            } catch (_: JoinException) {
                scope.launch { notACode = true }
            }
        }
    }

    fun confirmJoin() = tell { it.confirmJoin() }

    fun cancelJoin() = tell { it.cancelJoin() }

    suspend fun picture(conversation: String): ByteArray? {
        val c = client ?: return null
        return withContext(core) { c.picture(conversation) }
    }
}
