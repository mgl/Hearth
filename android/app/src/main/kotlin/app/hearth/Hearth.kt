package app.hearth

import android.app.Application
import android.content.res.Configuration
import android.os.Build
import app.hearth.core.Change
import app.hearth.core.Ringing
import app.hearth.core.speak

/** The profile stays open as long as the process, whatever its screens do. */
class Hearth : Application(), Outside {
    val session by lazy {
        val dir = filesDir.resolve("profile")
        Session(dir, "${Build.MANUFACTURER} ${Build.MODEL}", this) { Keys(this).profile() }
    }
    val waking by lazy { Waking(this) }
    val notices by lazy { Notices(this) }

    /** Whether the user looks at Hearth: they need no notification then. */
    var visible = false

    override fun onCreate() {
        super.onCreate()
        speak(getString(R.string.language))
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        speak(getString(R.string.language))
    }

    override fun alert(alert: Change.Alert) {
        if (waking.on == true && !visible) notices.alert(alert)
    }

    // on screen too: it is what rings
    override fun ringing(call: Ringing) {
        if (waking.on == true) notices.ringing(call)
    }

    override fun inCall(on: Boolean) {
        if (on) CallService.start(this) else CallService.stop(this)
    }

    override fun ringingOver(call: String) = notices.ringingOver(call)

    override fun unread(conversations: Set<String>) = notices.keepOnly(conversations)

    override fun wakeKey(key: ByteArray?) = waking.relay(session, key)

    override fun notWoken() = waking.refused()
}
