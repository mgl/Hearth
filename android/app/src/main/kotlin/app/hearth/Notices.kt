package app.hearth

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Person
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.os.Build
import androidx.annotation.StringRes
import app.hearth.core.Change
import app.hearth.core.Ringing

private const val MESSAGES = "messages"
private const val CALLS = "calls"
private const val QUIET = "quiet"
private const val CONVERSATION = "conversation"
private const val CHANNEL = "channel"
private const val ANSWER = "answer"
private const val IN_PROGRESS = "in progress"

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
        val quiet = NotificationManager.IMPORTANCE_LOW
        val inCall = NotificationChannel(IN_PROGRESS, context.getString(R.string.in_call), quiet)
        manager.createNotificationChannels(listOf(messages, calls, inCall))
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

    fun ringing(c: Ringing) {
        val text = context.getString(R.string.incoming_call)
        val open = Intent(context, MainActivity::class.java)
        val answer = activity("answer ${c.call}", Intent(open).putExtra(ANSWER, c.call))
        val decline =
            PendingIntent.getBroadcast(
                context,
                c.call.hashCode(),
                Intent(context, Decline::class.java).putExtra(CALL, c.call),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        val n =
            notice(CALLS, c.from, text, c.call, open)
                .setCategory(Notification.CATEGORY_CALL)
                .setTimeoutAfter(RINGS)
                // over the lock screen, where Android allows it
                .setFullScreenIntent(activity("ring ${c.call}", open), true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val who = Person.Builder().setName(c.from).setImportant(true).build()
            n.setStyle(Notification.CallStyle.forIncomingCall(who, decline, answer))
        } else {
            n.addAction(action(R.string.decline, decline)).addAction(action(R.string.answer, answer))
        }
        // until they answer, or no longer call
        manager.notify(c.call, 0, n.build().apply { flags = flags or Notification.FLAG_INSISTENT })
    }

    /** Stays while the call does. */
    fun inCall(title: String): Notification =
        notice(
                IN_PROGRESS,
                title,
                context.getString(R.string.in_call),
                "in call",
                Intent(context, MainActivity::class.java),
            )
            .setCategory(Notification.CATEGORY_CALL)
            .setAutoCancel(false)
            .setOngoing(true)
            .setUsesChronometer(true)
            .build()

    private fun action(@StringRes what: Int, does: PendingIntent) =
        Notification.Action.Builder(null, context.getString(what), does).build()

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
            .setContentIntent(activity(of, open))

    /** One for each `of`: the system tells them apart by it, not by their extras. */
    private fun activity(of: String, open: Intent) =
        PendingIntent.getActivity(
            context,
            of.hashCode(),
            open,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    companion object {
        /** The number of the notification of the call in progress. */
        const val IN_CALL = 1
        const val CALL = "call"

        /** The call that the user answers there. */
        fun answered(intent: Intent) = intent.getStringExtra(ANSWER)

        /** What the notification that the user tapped is about. */
        fun place(intent: Intent) =
            intent.getStringExtra(CONVERSATION)?.let { Place(it, intent.getStringExtra(CHANNEL)) }
    }
}

/** The button of a ringing notification. */
class Decline : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val call = intent.getStringExtra(Notices.CALL) ?: return
        (context.applicationContext as Hearth).session.decline(call)
    }
}
