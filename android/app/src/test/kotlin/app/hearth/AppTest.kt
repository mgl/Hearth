package app.hearth

import android.Manifest.permission.RECORD_AUDIO
import android.app.Application
import android.app.NotificationManager
import android.graphics.Bitmap
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performFirstLinkClick
import androidx.compose.ui.test.performTextInput
import androidx.test.core.app.ApplicationProvider
import app.hearth.core.Block
import app.hearth.core.BlockKind
import app.hearth.core.Change
import app.hearth.core.Passage
import app.hearth.core.Preview
import app.hearth.core.Ringing
import com.google.zxing.BarcodeFormat
import com.google.zxing.LuminanceSource
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.qrcode.QRCodeWriter
import java.io.File
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The whole app but the camera and the key store, against a real relay. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w400dp-h800dp-xhdpi", application = Application::class)
class AppTest {
    @get:Rule val compose = createComposeRule()
    @get:Rule val folder = TemporaryFolder()

    /** A relay, a computer to join and Sam, who answers (examples/desk.rs). */
    private lateinit var desk: Process

    @Before
    fun start() {
        desk =
            ProcessBuilder(System.getProperty("hearth.desk"))
                .redirectError(ProcessBuilder.Redirect.INHERIT)
                .start()
    }

    @After
    fun stop() {
        desk.destroyForcibly()
    }

    private fun see(text: String) =
        try {
            compose.waitUntil("“$text” to show", 30_000) {
                compose.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().isNotEmpty()
            }
        } catch (e: ComposeTimeoutException) {
            picture("failure")
            throw e
        }

    private fun picture(name: String) {
        val dir = File(System.getProperty("hearth.screenshots")!!).apply { mkdirs() }
        dir.resolve("$name.png").outputStream().use {
            val shown = compose.onRoot().captureToImage().asAndroidBitmap()
            shown.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
    }

    @Test
    fun aPhoneJoinsAndWrites() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val notices = Notices(context)
        val waking = Waking(context)
        var refused = false
        val calls = mutableListOf<Boolean>()
        val outside =
            object : Outside {
                lateinit var session: Session

                override fun alert(alert: Change.Alert) = notices.alert(alert)

                override fun ringing(call: Ringing) = notices.ringing(call)

                override fun ringingOver(call: String) = notices.ringingOver(call)

                override fun inCall(on: Boolean) {
                    calls += on
                }

                override fun unread(conversations: Set<String>) = notices.keepOnly(conversations)

                override fun wakeKey(key: ByteArray?) {
                    assertEquals(65, key?.size)
                    waking.relay(session, key)
                }

                override fun notWoken() {
                    refused = true
                }
            }
        val session = Session(folder.root.resolve("profile"), "Phone", outside) { "key" }
        outside.session = session
        compose.setContent { HearthTheme { App(session, waking) } }
        see("Scan the code")
        picture("1-join")

        compose.onNode(hasSetTextAction()).performTextInput("https://example.org")
        compose.onNodeWithText("Link").performClick()
        see("This is not the code of a Hearth device")

        // what the scanner does with the code on the computer's screen
        val link = desk.inputStream.bufferedReader().readLine()
        session.join(readCode(qr(link))!!)
        // both show the same number, and the computer has said yes
        see("They match")
        picture("2-compare")
        compose.onNodeWithText("They match").performClick()
        see("Hiking")
        see("Are you coming on Sunday?")
        picture("3-home")

        // no push service here: the user is told
        compose.onNodeWithText("Turn on").performClick()
        compose.onNodeWithContentDescription("Notifications").performClick()
        see("This phone has no push service")
        picture("5-notifications")
        compose.onNodeWithText("Close").performClick()
        // an address that the relay does not take
        session.wakeAt("https://example.org/", ByteArray(65) { 4 }, ByteArray(16))
        compose.waitUntil("the relay to refuse", 10_000) {
            compose.waitForIdle()
            refused
        }

        compose.onNodeWithText("Sam").performClick()
        see("Are you coming on Sunday?")
        compose.onNode(hasSetTextAction()).performTextInput("Yes, see you there!")
        compose.onNodeWithContentDescription("Send").performClick()
        see("You said: Yes, see you there!")
        compose.onNode(hasSetTextAction() and hasText("Message")).assertExists()
        picture("4-conversation")

        compose.waitUntil("the conversation to be read", 10_000) {
            // `home` changes on the main thread, which only runs when asked to
            compose.waitForIdle()
            session.home!!.conversations.all { it.unread == 0u }
        }

        // Sam answers, then calls back
        shadowOf(context).grantPermissions(RECORD_AUDIO)
        compose.onNodeWithContentDescription("Call").performClick()
        see("Call in progress")
        picture("7-call")
        compose.onNodeWithContentDescription("Mute").performClick()
        compose.waitUntil("a closed microphone", 10_000) {
            compose.waitForIdle()
            session.home!!.inCall!!.muted
        }
        compose.onNodeWithContentDescription("Hang up").performClick()
        see("Incoming call")
        picture("8-ringing")
        compose.onNodeWithText("Answer").performClick()
        see("Call in progress")
        compose.onNodeWithContentDescription("Hang up").performClick()
        compose.waitUntil("the end of the call", 10_000) {
            compose.waitForIdle()
            session.home!!.inCall == null
        }
        assertEquals(listOf(true, false, true, false), calls)

        // a group has several voice rooms
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("Hiking").performClick()
        compose.onNodeWithContentDescription("Join voice").performClick()
        see("Planning")
        picture("9-rooms")
        compose.onNodeWithText("Planning").performClick()
        see("Hiking · Planning")
        compose.onNodeWithContentDescription("Hang up").performClick()
        compose.waitUntil("the end of the call", 10_000) {
            compose.waitForIdle()
            session.home!!.inCall == null
        }

        compose.onNodeWithContentDescription("Back").performClick()
        see("Hiking")
        assertNull(session.failure)
    }

    @Test
    fun aMessageShowsItsFormAndWhatItHidesOnceTouched() {
        val plain = Passage("", false, false, false, false, false, null)
        val text =
            listOf(
                plain.copy(text = "See "),
                plain.copy(text = "you", bold = true, italic = true),
                plain.copy(text = " at "),
                plain.copy(text = "Sam’s", hidden = true),
                plain.copy(text = ", "),
                plain.copy(text = "not mine", struck = true),
                plain.copy(text = " "),
                plain.copy(text = "ok()", code = true),
            )
        val blocks =
            listOf(
                Block(BlockKind.QUOTE, listOf(plain.copy(text = "Where is the party?"))),
                Block(BlockKind.TEXT, text),
                Block(BlockKind.CODE, listOf(plain.copy(text = "fun main() {\n    println(1)\n}"))),
            )
        compose.setContent {
            HearthTheme {
                Column {
                    MessageText(blocks)
                    PreviewCard(Preview("https://example.org", "A page", "What it says"))
                }
            }
        }
        see("See you at ■■■■■, not mine")
        picture("9-form")
        compose.onNodeWithText("See you", substring = true).performFirstLinkClick()
        see("See you at Sam’s, not mine")
    }

    @Test
    @Config(qualifiers = "+fr")
    fun aFrenchPhoneSpeaksFrench() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        assertEquals("fr", context.getString(R.string.language))
        val session = Session(folder.root.resolve("profile"), "Phone", Nobody) { "key" }
        compose.setContent { HearthTheme { App(session, Waking(context)) } }
        see("Scanner le code")
        picture("6-french")
    }

    @Test
    fun aNotificationGoesOnceItsConversationIsRead() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val manager = context.getSystemService(NotificationManager::class.java)
        fun shown() = manager.activeNotifications.map { it.tag }.toSet()
        val notices = Notices(context)
        for (body in listOf("hello", "are you there?")) {
            notices.alert(Change.Alert("@sam", null, "Sam", body, false))
        }
        notices.alert(Change.Alert("#hiking", "general", "Alex, Hiking", "Sunday?", false))
        notices.ringing(Ringing("07", "Sam"))
        assertEquals(setOf("@sam", "#hiking", "07"), shown())

        val group = manager.activeNotifications.single { it.tag == "#hiking" }.notification
        val opens = shadowOf(group.contentIntent).savedIntent
        assertEquals(Place("#hiking", "general"), Notices.place(opens))

        notices.keepOnly(setOf("#hiking"))
        assertEquals(setOf("#hiking", "07"), shown())
        notices.ringingOver("07")
        assertEquals(setOf("#hiking"), shown())
    }

    @Test
    fun onlyTheCodeOfADeviceIsRead() {
        val link = "hearth://device/x?relay=r:1"
        assertEquals(link, readCode(qr(link)))
        assertNull(readCode(qr("https://example.org")))
        assertNull(readCode(RGBLuminanceSource(64, 64, IntArray(64 * 64))))
    }

    private fun qr(text: String): LuminanceSource {
        val size = 400
        val dots = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, size, size)
        val pixels = IntArray(size * size) { if (dots[it % size, it / size]) 0 else 0xffffff }
        return RGBLuminanceSource(size, size, pixels)
    }
}

private object Nobody : Outside {
    override fun alert(alert: Change.Alert) = Unit

    override fun ringing(call: Ringing) = Unit

    override fun inCall(on: Boolean) = Unit

    override fun ringingOver(call: String) = Unit

    override fun unread(conversations: Set<String>) = Unit

    override fun wakeKey(key: ByteArray?) = Unit

    override fun notWoken() = Unit
}
