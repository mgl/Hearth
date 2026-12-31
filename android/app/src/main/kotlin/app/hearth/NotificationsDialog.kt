package app.hearth

import android.Manifest
import android.app.NotificationManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp

/** What turns notifications on or off, once Android allows them. */
@Composable
private fun chooser(waking: Waking): (Boolean) -> Unit {
    val manager = LocalContext.current.getSystemService(NotificationManager::class.java)
    fun turnOn() {
        waking.choose(manager.areNotificationsEnabled())
        if (waking.on == false) waking.trouble = R.string.not_allowed
    }
    val ask = rememberLauncherForActivityResult(RequestPermission()) { turnOn() }
    return { on ->
        when {
            !on -> waking.choose(false)
            manager.areNotificationsEnabled() -> turnOn()
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU ->
                ask.launch(Manifest.permission.POST_NOTIFICATIONS)
            else -> turnOn()
        }
    }
}

@Composable
fun NotificationsDialog(waking: Waking, onClose: () -> Unit) {
    val choose = chooser(waking)
    val on = waking.on == true
    AlertDialog(
        onClose,
        confirmButton = { TextButton(onClose) { Text(stringResource(R.string.close)) } },
        title = { Text(stringResource(R.string.notifications)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(
                    Modifier.fillMaxWidth().toggleable(on, role = Role.Switch, onValueChange = choose),
                    Arrangement.spacedBy(12.dp),
                    Alignment.CenterVertically,
                ) {
                    Text(stringResource(R.string.notify_me), Modifier.weight(1f))
                    Switch(on, null)
                }
                Text(
                    stringResource(R.string.how_waking_works),
                    style = MaterialTheme.typography.bodySmall,
                )
                waking.trouble?.let {
                    Text(stringResource(it), color = MaterialTheme.colorScheme.error)
                }
            }
        },
    )
}

/** Offered once: until the user chooses. */
@Composable
fun NotificationsOffer(waking: Waking) {
    val choose = chooser(waking)
    val colors = CardDefaults.cardColors(MaterialTheme.colorScheme.surfaceContainerHigh)
    Card(Modifier.fillMaxWidth().padding(16.dp, 8.dp), colors = colors) {
        Column(Modifier.padding(16.dp, 12.dp, 16.dp, 4.dp)) {
            Text(stringResource(R.string.notify_me), style = MaterialTheme.typography.titleMedium)
            Text(stringResource(R.string.how_waking_works), style = MaterialTheme.typography.bodySmall)
            Row(Modifier.align(Alignment.End)) {
                TextButton({ choose(false) }) { Text(stringResource(R.string.not_now)) }
                TextButton({ choose(true) }) { Text(stringResource(R.string.turn_on)) }
            }
        }
    }
}
