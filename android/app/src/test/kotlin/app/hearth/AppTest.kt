package app.hearth

import android.graphics.Bitmap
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
import androidx.compose.ui.test.performTextInput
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
import org.robolectric.annotation.Config

/** The whole app but the camera and the key store, against a real relay. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w400dp-h800dp-xhdpi", application = android.app.Application::class)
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
        val session = Session(folder.root.resolve("profile"), "Phone") { "key" }
        compose.setContent { HearthTheme { App(session) } }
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
        compose.onNodeWithContentDescription("Back").performClick()
        see("Hiking")
        assertNull(session.failure)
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
