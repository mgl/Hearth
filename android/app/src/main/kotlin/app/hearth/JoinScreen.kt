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
import androidx.compose.ui.res.painterResource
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
        Image(painterResource(R.drawable.flame), null, Modifier.size(120.dp))
        if (joining == Joining.COMPARE) {
            Text(check, style = MaterialTheme.typography.displaySmall)
            Text(
                "Your computer shows a number too. Go on only if it is this one: " +
                    "otherwise someone else is answering.",
                textAlign = TextAlign.Center,
            )
            Button(session::confirmJoin, Modifier.fillMaxWidth()) { Text("They match") }
            TextButton(session::cancelJoin) { Text("Cancel") }
            return@Column
        }
        if (joining != Joining.NO) {
            CircularProgressIndicator()
            Text(
                when (joining) {
                    Joining.COPYING -> "Copying your profile…"
                    else -> "Now accept this phone on your computer."
                },
                textAlign = TextAlign.Center,
            )
            TextButton(session::cancelJoin) { Text("Cancel") }
            return@Column
        }
        Text("Link this phone", style = MaterialTheme.typography.headlineSmall)
        Text(
            "On your computer, open Hearth, then Settings, Devices and Add a device. " +
                "Scan the code it shows.",
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Button({ scanning = true }, Modifier.fillMaxWidth()) { Text("Scan the code") }
        OutlinedTextField(
            pasted,
            { pasted = it },
            Modifier.fillMaxWidth(),
            label = { Text("Or paste its link") },
            placeholder = { Text("hearth://device/…") },
            singleLine = true,
        )
        if (pasted.isNotBlank()) {
            TextButton({ session.join(pasted) }) { Text("Link") }
        }
    }
}
