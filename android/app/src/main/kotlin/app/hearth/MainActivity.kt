package app.hearth

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge

class MainActivity : ComponentActivity() {
    private val session
        get() = (application as Hearth).session

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { HearthTheme { App(session) } }
    }

    override fun onStart() {
        super.onStart()
        // the phone may have cut the connection while the app was away
        session.reconnect()
    }
}
