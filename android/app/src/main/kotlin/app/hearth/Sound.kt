package app.hearth

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Build
import android.util.Log
import app.hearth.core.heard
import app.hearth.core.play
import kotlin.concurrent.thread

private const val RATE = 48_000
/** 20 ms of sound, in bytes. */
private const val FRAME = RATE / 50 * 2

/**
 * The microphone and the speaker during a call. The phone cancels the echo and
 * the noise, and plays in the earpiece, or in a headset if there is one.
 */
class Sound(context: Context) {
    private val manager = context.getSystemService(AudioManager::class.java)
    private val voice =
        AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()
    private val focus =
        AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
            .setAudioAttributes(voice)
            .build()
    @Volatile private var on = true
    private val threads =
        listOf(thread(name = "microphone") { record() }, thread(name = "speaker") { play() })

    init {
        manager.mode = AudioManager.MODE_IN_COMMUNICATION
        manager.requestAudioFocus(focus)
        loud(false)
    }

    /** Through the loudspeaker rather than the earpiece or the headset. */
    fun loud(loud: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            @Suppress("DEPRECATION")
            manager.isSpeakerphoneOn = loud
            return
        }
        val all = manager.availableCommunicationDevices
        val wanted = if (loud) listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER) else NEAR
        val device = wanted.firstNotNullOfOrNull { type -> all.find { it.type == type } }
        if (device == null) manager.clearCommunicationDevice()
        else manager.setCommunicationDevice(device)
    }

    fun stop() {
        on = false
        threads.forEach(Thread::join)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) manager.clearCommunicationDevice()
        manager.mode = AudioManager.MODE_NORMAL
        manager.abandonAudioFocusRequest(focus)
    }

    // asked for before the call starts (Microphone.kt)
    @SuppressLint("MissingPermission")
    private fun record() {
        val mono = AudioFormat.CHANNEL_IN_MONO
        val pcm = AudioFormat.ENCODING_PCM_16BIT
        val room = maxOf(AudioRecord.getMinBufferSize(RATE, mono, pcm), 2 * FRAME)
        val source = MediaRecorder.AudioSource.VOICE_COMMUNICATION
        val microphone =
            try {
                AudioRecord(source, RATE, mono, pcm, room).also { it.startRecording() }
            } catch (e: RuntimeException) {
                Log.w("Hearth", "no microphone", e)
                return
            }
        val sound = ByteArray(FRAME)
        while (on) {
            val read = microphone.read(sound, 0, FRAME)
            if (read < 0) break
            heard(if (read == FRAME) sound else sound.copyOf(read))
        }
        microphone.release()
    }

    private fun play() {
        val mono = AudioFormat.CHANNEL_OUT_MONO
        val pcm = AudioFormat.ENCODING_PCM_16BIT
        val room = maxOf(AudioTrack.getMinBufferSize(RATE, mono, pcm), 2 * FRAME)
        val format =
            AudioFormat.Builder().setSampleRate(RATE).setChannelMask(mono).setEncoding(pcm).build()
        val speaker =
            AudioTrack.Builder()
                .setAudioAttributes(voice)
                .setAudioFormat(format)
                .setBufferSizeInBytes(room)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .build()
        speaker.play()
        // this waits until there is room, which sets the pace
        while (on) {
            if (speaker.write(play(FRAME.toUInt()), 0, FRAME) < 0) break
        }
        speaker.release()
    }

    private companion object {
        /** Where a private voice goes, the best first. */
        val NEAR =
            listOf(
                AudioDeviceInfo.TYPE_BLE_HEADSET,
                AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                AudioDeviceInfo.TYPE_USB_HEADSET,
                AudioDeviceInfo.TYPE_WIRED_HEADSET,
                AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                AudioDeviceInfo.TYPE_BUILTIN_EARPIECE,
            )
    }
}
