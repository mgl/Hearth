package app.hearth

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import app.hearth.core.Account
import app.hearth.core.Connection

@Composable
fun App(session: Session, waking: Waking) {
    val snackbar = remember { SnackbarHostState() }
    val notACode = stringResource(R.string.not_a_code)
    LaunchedEffect(session.notACode) {
        if (session.notACode) {
            session.notACode = false
            session.error = notACode
        }
    }
    LaunchedEffect(session.error) {
        session.error?.let {
            snackbar.showSnackbar(it, withDismissAction = true)
            session.error = null
        }
    }
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.safeDrawingPadding()) {
            val home = session.home
            val place = session.place
            val open = home?.conversations?.find { it.id == place?.conversation }
            when {
                session.failure != null ->
                    Notice(stringResource(R.string.does_not_open), session.failure.orEmpty())
                home == null || home.account == Account.LOADING -> Loading()
                home.account == Account.NEW -> JoinScreen(session, home.joining, home.check)
                home.account == Account.REMOVED ->
                    Notice(
                        stringResource(R.string.removed),
                        stringResource(R.string.removed_how),
                    )
                else ->
                    Column {
                        Calls(session, home)
                        if (open != null && place != null) {
                            BackHandler { session.leave() }
                            ConversationScreen(session, open, place, home)
                        } else {
                            HomeScreen(session, waking, home)
                        }
                    }
            }
            // not at the bottom, where people write
            SnackbarHost(snackbar, Modifier.align(Alignment.TopCenter))
        }
    }
}

@Composable
private fun Loading() {
    Box(Modifier.fillMaxSize(), Alignment.Center) { CircularProgressIndicator() }
}

@Composable
private fun Notice(title: String, text: String) {
    Column(
        Modifier.fillMaxSize().padding(32.dp),
        Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        Text(title, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
        Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
    }
}

/** Nothing while connected. */
@Composable
fun ConnectionBar(connection: Connection) {
    val text =
        when (connection) {
            is Connection.Connected -> return
            is Connection.Connecting -> stringResource(R.string.connecting)
            is Connection.Offline -> stringResource(R.string.offline, connection.reason)
            is Connection.NotLetIn -> stringResource(R.string.not_let_in)
            is Connection.Refused -> stringResource(R.string.refused)
        }
    Text(
        text,
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
            .padding(16.dp, 6.dp),
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 2,
    )
}
