package app.hearth

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import app.hearth.core.Change

private const val MESSAGES = "messages"
private const val CALLS = "calls"
private const val QUIET = "quiet"
private const val CONVERSATION = "conversation"
private const val CHANNEL = "channel"

/** RING_TIMEOUT in crates/client/src/engine.rs */
private const val RINGS = 45_000L

/** The notifications of the phone: one for each conversation, and each call. */
class Notices(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    init {
        val high = NotificationManager.IMPORTANCE_HIGH
        val calls = NotificationChannel(CALLS, context.getString(R.string.calls), high)
        calls.setSound(
            RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE),
            AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE).build(),
        )
        val messages = NotificationChannel(MESSAGES, context.getString(R.string.messages), high)
        manager.createNotificationChannels(listOf(messages, calls))
    }

    fun alert(a: Change.Alert) {
        val open =
            Intent(context, MainActivity::class.java)
                .putExtra(CONVERSATION, a.conversation)
                .putExtra(CHANNEL, a.channel)
        val n =
            notice(MESSAGES, a.title, a.body, a.conversation, open)
                .setCategory(Notification.CATEGORY_MESSAGE)
        // how one notification of a channel makes no sound
        if (a.quiet) n.setGroup(QUIET).setGroupAlertBehavior(Notification.GROUP_ALERT_SUMMARY)
        manager.notify(a.conversation, 0, n.build())
    }

    fun ringing(c: Change.Ringing) {
        val text = context.getString(R.string.incoming_call)
        val n =
            notice(CALLS, c.from, text, c.call, Intent(context, MainActivity::class.java))
                .setCategory(Notification.CATEGORY_CALL)
                .setTimeoutAfter(RINGS)
        manager.notify(c.call, 0, n.build())
    }

    fun ringingOver(call: String) = manager.cancel(call, 0)

    /** Take away what the user has read, here or on another device. */
    fun keepOnly(unread: Set<String>) {
        for (n in manager.activeNotifications) {
            val conversation = n.tag?.takeIf { n.notification.channelId == MESSAGES } ?: continue
            if (conversation !in unread) manager.cancel(conversation, 0)
        }
    }

    private fun notice(channel: String, title: String, text: String, of: String, open: Intent) =
        Notification.Builder(context, channel)
            .setSmallIcon(R.drawable.notice)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setAutoCancel(true)
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    // one for each: the system tells them apart by this, not by the extras
                    of.hashCode(),
                    open,
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                )
            )

    companion object {
        /** What the notification that the user tapped is about. */
        fun place(intent: Intent) =
            intent.getStringExtra(CONVERSATION)?.let { Place(it, intent.getStringExtra(CHANNEL)) }
    }
}
