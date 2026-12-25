package app.hearth

import android.app.Application
import android.os.Build

/** The profile stays open as long as the process, whatever its screens do. */
class Hearth : Application() {
    val session by lazy {
        val dir = filesDir.resolve("profile")
        Session(dir, "${Build.MANUFACTURER} ${Build.MODEL}") { Keys(this).profile() }
    }
}
