package app.hearth

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge

class MainActivity : ComponentActivity() {
    private val app
        get() = application as Hearth

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) follow(intent)
        setContent { HearthTheme { App(app.session, app.waking) } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        follow(intent)
    }

    private fun follow(intent: Intent) {
        Notices.place(intent)?.let(app.session::open)
        Notices.answered(intent)?.let { app.session.answering = it }
    }

    override fun onStart() {
        super.onStart()
        app.visible = true
        // the phone may have cut the connection while the app was away
        app.session.reconnect()
    }

    override fun onStop() {
        app.visible = false
        super.onStop()
    }
}
