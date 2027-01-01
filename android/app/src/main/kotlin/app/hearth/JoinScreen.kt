package app.hearth

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import app.hearth.core.Joining

/** A new profile: make this phone a device of someone who is on a computer. */
@Composable
fun JoinScreen(session: Session, joining: Joining, check: String) {
    var scanning by rememberSaveable { mutableStateOf(false) }
    var pasted by rememberSaveable { mutableStateOf("") }
    if (scanning && joining == Joining.NO) {
        Scanner(
            onCode = {
                scanning = false
                session.join(it)
            },
            onClose = { scanning = false },
        )
        return
    }
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(32.dp),
        Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        Image(
            painterResource(R.drawable.flame),
            null,
            Modifier.size(120.dp),
            colorFilter = ColorFilter.tint(MaterialTheme.colorScheme.onSurface),
        )
        if (joining == Joining.COMPARE) {
            Text(check, style = MaterialTheme.typography.displaySmall)
            Text(
                stringResource(R.string.compare),
                textAlign = TextAlign.Center,
            )
            Button(session::confirmJoin, Modifier.fillMaxWidth()) { Text(stringResource(R.string.they_match)) }
            TextButton(session::cancelJoin) { Text(stringResource(R.string.cancel)) }
            return@Column
        }
        if (joining != Joining.NO) {
            CircularProgressIndicator()
            Text(
                stringResource(
                    when (joining) {
                        Joining.COPYING -> R.string.copying
                        else -> R.string.accept_on_computer
                    }
                ),
                textAlign = TextAlign.Center,
            )
            TextButton(session::cancelJoin) { Text(stringResource(R.string.cancel)) }
            return@Column
        }
        Text(stringResource(R.string.link_this_phone), style = MaterialTheme.typography.headlineSmall)
        Text(
            stringResource(R.string.link_how),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Button({ scanning = true }, Modifier.fillMaxWidth()) { Text(stringResource(R.string.scan)) }
        OutlinedTextField(
            pasted,
            { pasted = it },
            Modifier.fillMaxWidth(),
            label = { Text(stringResource(R.string.paste)) },
            placeholder = { Text("hearth://device/…") },
            singleLine = true,
        )
        if (pasted.isNotBlank()) {
            TextButton({ session.join(pasted) }) { Text(stringResource(R.string.link)) }
        }
    }
}
