package app.hearth

import android.Manifest.permission.RECORD_AUDIO
import android.content.pm.PackageManager.PERMISSION_GRANTED
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.FilledIconToggleButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat.checkSelfPermission
import app.hearth.core.Home
import app.hearth.core.InCall
import app.hearth.core.Ringing

/** Does something that needs the microphone, once the user allows it. */
@Composable
fun withMicrophone(session: Session): (() -> Unit) -> Unit {
    val context = LocalContext.current
    val refused = stringResource(R.string.microphone_refused)
    var then by remember { mutableStateOf<(() -> Unit)?>(null) }
    val ask = rememberLauncherForActivityResult(RequestPermission()) { allowed ->
        if (allowed) then?.invoke() else session.error = refused
        then = null
    }
    return { action ->
        if (checkSelfPermission(context, RECORD_AUDIO) == PERMISSION_GRANTED) {
            action()
        } else {
            then = action
            ask.launch(RECORD_AUDIO)
        }
    }
}

/** Above everything else: who calls, and the call in progress. */
@Composable
fun Calls(session: Session, home: Home) {
    val microphone = withMicrophone(session)
    // from its notification
    LaunchedEffect(session.answering) {
        session.answering?.let { call ->
            session.answering = null
            microphone { session.answer(call) }
        }
    }
    home.inCall?.let { CallPanel(session, it) }
    for (r in home.ringing) {
        RingingPanel(r, { session.decline(r.call) }) { microphone { session.answer(r.call) } }
    }
}

@Composable
private fun RingingPanel(ringing: Ringing, onDecline: () -> Unit, onAnswer: () -> Unit) {
    Panel(ringing.from, stringResource(R.string.incoming_call)) {
        Button(
            onDecline,
            colors = ButtonDefaults.buttonColors(MaterialTheme.colorScheme.error),
        ) {
            Text(stringResource(R.string.decline))
        }
        Button(onAnswer) { Text(stringResource(R.string.answer)) }
    }
}

@Composable
private fun CallPanel(session: Session, call: InCall) {
    val there = call.people.filter { it.connected }.joinToString { it.name }
    val state =
        when {
            call.calling -> stringResource(R.string.calling)
            call.people.isEmpty() -> stringResource(R.string.nobody_yet)
            there.isEmpty() -> stringResource(R.string.connecting)
            // said by the title
            there == call.title -> stringResource(R.string.in_call)
            else -> there
        }
    Panel(call.title, state, call.trouble ?: stringResource(R.string.video_elsewhere).takeIf { call.video }) {
        val microphone = if (call.muted) R.drawable.mic_off else R.drawable.mic
        Toggle(call.muted, microphone, R.string.mute, session::mute)
        Toggle(session.loud, R.drawable.speaker, R.string.loudspeaker, session::speakLoud)
        FilledIconButton(
            session::hangUp,
            colors = IconButtonDefaults.filledIconButtonColors(MaterialTheme.colorScheme.error),
        ) {
            Icon(painterResource(R.drawable.phone_off), stringResource(R.string.hang_up))
        }
    }
}

@Composable
private fun Toggle(
    on: Boolean,
    @DrawableRes icon: Int,
    @StringRes what: Int,
    onChange: (Boolean) -> Unit,
) {
    FilledIconToggleButton(on, onChange) { Icon(painterResource(icon), stringResource(what)) }
}

@Composable
private fun Panel(
    title: String,
    state: String,
    note: String? = null,
    buttons: @Composable () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    Column(
        Modifier.fillMaxWidth().background(colors.primaryContainer).padding(16.dp, 8.dp),
        Arrangement.spacedBy(4.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text(
                    title,
                    color = colors.onPrimaryContainer,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    state,
                    color = colors.onPrimaryContainer,
                    style = MaterialTheme.typography.bodySmall,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            buttons()
        }
        note?.let {
            Text(it, color = colors.onPrimaryContainer, style = MaterialTheme.typography.bodySmall)
        }
    }
}
