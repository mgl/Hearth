package app.hearth

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

private const val STORE = "AndroidKeyStore"
private const val NAME = "profile"
private const val CIPHER = "AES/GCM/NoPadding"
private const val NONCE = 12

/**
 * The key that seals the profile: random, kept in a file that only a key of
 * the phone's key store opens. That one never leaves the secure hardware, so
 * the app's files are of no use on another device.
 */
class Keys(context: Context) {
    private val file = context.filesDir.resolve("key")

    fun profile(): String = if (file.exists()) open(file.readBytes()) else make()

    private fun make(): String {
        val key = Base64.encodeToString(ByteArray(32).also(SecureRandom()::nextBytes), Base64.NO_WRAP)
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.ENCRYPT_MODE, wrapping() ?: newWrapping())
        // whole or not at all: a profile without its key is lost
        val half = file.resolveSibling("key.new")
        half.outputStream().use {
            it.write(cipher.iv + cipher.doFinal(key.toByteArray()))
            it.fd.sync()
        }
        check(half.renameTo(file)) { "could not save the key of the profile" }
        return key
    }

    private fun open(sealed: ByteArray): String {
        val key = checkNotNull(wrapping()) { "the phone no longer has the key of this profile" }
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, sealed, 0, NONCE))
        return String(cipher.doFinal(sealed, NONCE, sealed.size - NONCE))
    }

    private fun wrapping() =
        KeyStore.getInstance(STORE).apply { load(null) }.getKey(NAME, null) as SecretKey?

    private fun newWrapping(): SecretKey {
        val use = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val spec =
            KeyGenParameterSpec.Builder(NAME, use)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE).run {
            init(spec)
            generateKey()
        }
    }
}
