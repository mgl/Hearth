package app.hearth

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.os.Build
import android.util.Base64
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.edit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage

private const val ON = "on"
private const val BASE64 = Base64.URL_SAFE or Base64.NO_WRAP or Base64.NO_PADDING

/**
 * Whether the user wants notifications. If so the relay wakes this phone when
 * something comes: through Google with nobody in between, or through another
 * UnifiedPush service on a phone without Google. Used from the main thread.
 */
class Waking(private val context: Context, private val scope: CoroutineScope = MainScope()) {
    private val kept = context.getSharedPreferences("waking", Context.MODE_PRIVATE)
    private var session: Session? = null
    /** What the relay signs with; null until we know, or when it wakes nobody. */
    private var key: ByteArray? = null
    /** One step at a time: the last choice wins. */
    private val steps = Dispatchers.IO.limitedParallelism(1)

    /** Null until the user chooses. */
    var on by mutableStateOf(if (ON in kept) kept.getBoolean(ON, false) else null)
        private set

    /** Why the phone is not woken, though the user wants it. */
    @get:StringRes
    var trouble by mutableStateOf<Int?>(null)

    fun choose(on: Boolean) {
        this.on = on
        kept.edit { putBoolean(ON, on) }
        session?.let { if (on) start(it) else stop(it) }
    }

    /** We are connected to a relay, which signs with this key. */
    fun relay(session: Session, key: ByteArray?) {
        this.session = session
        this.key = key
        when (on) {
            true -> start(session)
            false -> session.neverWake()
            null -> {}
        }
    }

    private fun start(session: Session) {
        trouble = null
        val key = key
        if (key == null) {
            trouble = R.string.relay_wakes_nobody
            return
        }
        scope.launch {
            val found =
                withContext(steps) {
                    val all = UnifiedPush.getDistributors(context)
                    // ours first: it asks Google without another app
                    val chosen = context.packageName.takeIf(all::contains) ?: all.firstOrNull()
                    chosen?.let {
                        UnifiedPush.saveDistributor(context, it)
                        UnifiedPush.register(context, vapid = Base64.encodeToString(key, BASE64))
                    }
                }
            if (found == null) trouble = R.string.no_push_service
        }
    }

    private fun stop(session: Session) {
        trouble = null
        session.neverWake()
        scope.launch(steps) { UnifiedPush.unregister(context) }
    }

    fun refused() {
        if (on == true) trouble = R.string.relay_wakes_nobody
    }

    fun failed() {
        if (on == true) trouble = R.string.push_service_failed
    }

    fun address(session: Session, at: PushEndpoint) {
        val keys = at.pubKeySet
        if (on != true || keys == null) return
        trouble = null
        session.wakeAt(
            at.url,
            Base64.decode(keys.pubKey, BASE64),
            Base64.decode(keys.auth, BASE64),
        )
    }
}

/** What the push service says. */
class Push : PushService() {
    private val app
        get() = application as Hearth

    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) =
        app.waking.address(app.session, endpoint)

    /** The relay has something for us: it does not say what. */
    override fun onMessage(message: PushMessage, instance: String) {
        app.session.reconnect()
        Fetch.start(this)
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) = app.waking.failed()

    override fun onUnregistered(instance: String) = app.waking.failed()
}

/** Keeps the app running, though it is not on screen, while it fetches. */
class Fetch : JobService() {
    private var work: Job? = null

    override fun onStartJob(params: JobParameters): Boolean {
        val session = (application as Hearth).session
        work =
            MainScope().launch {
                session.fetch()
                jobFinished(params, false)
            }
        return true
    }

    /** Android wants us to stop, and may start us again. */
    override fun onStopJob(params: JobParameters): Boolean {
        work?.cancel()
        return true
    }

    companion object {
        fun start(context: Context) {
            val job =
                JobInfo.Builder(1, ComponentName(context, Fetch::class.java))
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) job.setExpedited(true)
            context.getSystemService(JobScheduler::class.java).schedule(job.build())
        }
    }
}
