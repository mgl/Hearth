package app.hearth

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.PowerManager
import android.util.Log

/** Keeps the call going, and its microphone open, when Hearth is not on screen. */
class CallService : Service() {
    private var sound: Sound? = null
    /** Turns the screen off against the ear. */
    private val ear by lazy {
        val level = PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK
        getSystemService(PowerManager::class.java)
            .takeIf { it.isWakeLockLevelSupported(level) }
            ?.newWakeLock(level, "hearth:ear")
            ?.apply { setReferenceCounted(false) }
    }

    override fun onBind(intent: Intent?) = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val app = application as Hearth
        val call = app.session.home?.inCall
        val title = call?.title ?: getString(R.string.app_name)
        val type =
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) 0
            else ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        startForeground(Notices.IN_CALL, app.notices.inCall(title), type)
        if (call == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        val sound = sound ?: Sound(this).also { sound = it }
        sound.loud(app.session.loud)
        if (app.session.loud) ear?.release() else ear?.acquire(LONGEST)
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        ear?.release()
        sound?.stop()
        sound = null
        super.onDestroy()
    }

    companion object {
        private const val LONGEST = 12 * 3600 * 1000L

        /** Start, or follow what changed; the user has just asked for it. */
        fun start(context: Context) {
            try {
                context.startForegroundService(Intent(context, CallService::class.java))
            } catch (e: RuntimeException) {
                // Android forbids it from the background, but there is no call then
                Log.w("Hearth", "no sound for this call", e)
            }
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, CallService::class.java))
        }
    }
}
