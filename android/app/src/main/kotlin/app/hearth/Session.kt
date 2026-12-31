package app.hearth

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.hearth.core.Change
import app.hearth.core.Client
import app.hearth.core.Conversation
import app.hearth.core.Home
import app.hearth.core.JoinException
import app.hearth.core.Message
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** What is open: a conversation, and in a group one of its channels. */
data class Place(val conversation: String, val channel: String?)

/**
 * The profile, and what the screens show of it. Used from the main thread;
 * the core works on others.
 */
class Session(
    private val dir: File,
    private val phone: String,
    private val key: () -> String,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    /** One call at a time, in order. */
    private val core = Dispatchers.IO.limitedParallelism(1)
    private var client: Client? = null

    var home by mutableStateOf<Home?>(null)
        private set

    var place by mutableStateOf<Place?>(null)
        private set

    /** Those of [place], oldest first. */
    var messages by mutableStateOf(emptyList<Message>())
        private set

    /** Something to tell the user, until they have seen it. */
    var error by mutableStateOf<String?>(null)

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
        home = withContext(core) { c.home() }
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

    fun open(c: Conversation, channel: String? = c.channels.firstOrNull()) {
        place = Place(c.id, channel)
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

    fun reconnect() = tell { it.reconnect() }

    fun join(code: String) {
        error = null
        tell {
            try {
                it.join(code, phone)
            } catch (_: JoinException) {
                scope.launch { error = "This is not the code of a Hearth device." }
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
