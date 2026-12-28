package io.github.brpjerry.coversync

import android.content.Context
import android.os.Environment
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.core.content.edit
import java.io.File
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** The server this phone is paired with, and the token it gave: for all of the server, or syncing only. */
data class Pairing(val server: String, val device: String, val token: String, val manages: Boolean) {
    override fun toString() = "Pairing($server, $device)"
}

/** What the app remembers. The token is encrypted with a key that never leaves the phone. */
class Store(context: Context) {
    private val prefs = context.getSharedPreferences("coversync", Context.MODE_PRIVATE)
    private val _pairing = MutableStateFlow(readPairing())
    private val _folder = MutableStateFlow(File(prefs.getString(FOLDER, null) ?: DEFAULT_FOLDER))
    private val _last = MutableStateFlow(prefs.getString(LAST, null)?.let { json.decodeFromString<LastSync>(it) })

    val pairing: StateFlow<Pairing?> = _pairing.asStateFlow()

    /** The folder on shared storage that the copy of the Library is in. */
    val folder: StateFlow<File> = _folder.asStateFlow()

    /** The last sync of this folder that did something, or didn't get to its end. */
    val last: StateFlow<LastSync?> = _last.asStateFlow()

    /** Whether the folder has held a whole copy of this server's Library. */
    var filled: Boolean
        get() = prefs.getBoolean(FILLED, false)
        set(filled) = prefs.edit { putBoolean(FILLED, filled) }

    /** The port this pairing's pages were last shown from. */
    var webPort: UShort?
        get() = prefs.getInt(WEB_PORT, 0).takeIf { it != 0 }?.toUShort()
        set(port) = prefs.edit { putInt(WEB_PORT, port?.toInt() ?: 0) }

    /** Whether the server was asked which files the phone holds since a sync last changed them. */
    var filesRead: Boolean
        get() = prefs.getBoolean(FILES_READ, false)
        set(read) = prefs.edit { putBoolean(FILES_READ, read) }

    fun pair(pairing: Pairing) {
        prefs.edit {
            putString(SERVER, pairing.server)
            putString(DEVICE, pairing.device)
            putString(TOKEN, TokenKey.encrypt(pairing.token))
            putBoolean(MANAGES, pairing.manages)
            remove(WEB_PORT)
            remove(FILLED)
            remove(FILES_READ)
            remove(LAST)
        }
        _last.value = null
        _pairing.value = pairing
    }

    fun unpair() {
        prefs.edit {
            remove(SERVER)
            remove(DEVICE)
            remove(TOKEN)
            remove(MANAGES)
            remove(WEB_PORT)
            remove(FILLED)
        }
        _pairing.value = null
    }

    fun setFolder(folder: File) {
        prefs.edit {
            putString(FOLDER, folder.path)
            remove(FILLED)
            // It may hold files already.
            remove(FILES_READ)
            remove(LAST)
        }
        _last.value = null
        _folder.value = folder
    }

    fun setLast(last: LastSync) {
        prefs.edit { putString(LAST, json.encodeToString(last)) }
        _last.value = last
    }

    /** None if the token's key is gone, too: pairing again makes another. */
    private fun readPairing(): Pairing? = Pairing(
        server = prefs.getString(SERVER, null) ?: return null,
        device = prefs.getString(DEVICE, null) ?: return null,
        token = TokenKey.decrypt(prefs.getString(TOKEN, null) ?: return null) ?: return null,
        manages = prefs.getBoolean(MANAGES, true),
    )

    private companion object {
        const val SERVER = "server"
        const val DEVICE = "device"
        const val TOKEN = "token"
        const val MANAGES = "manages"
        const val FOLDER = "folder"
        const val FILLED = "filled"
        const val WEB_PORT = "web port"
        const val FILES_READ = "files-read"
        const val LAST = "last-sync"

        // A debug build beside the real app stays out of its folder.
        val DEFAULT_FOLDER = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_MUSIC)
            .resolve(if (BuildConfig.DEBUG) "Coversync debug" else "Coversync").path
    }
}

private object TokenKey {
    private const val STORE = "AndroidKeyStore"
    private const val ALIAS = "token"
    private const val CIPHER = "AES/GCM/NoPadding"
    private const val TAG_BITS = 128

    /** The nonce and what it encrypted, in Base64. Each pairing makes a new key: the old may be damaged. */
    fun encrypt(token: String): String {
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.ENCRYPT_MODE, newKey())
        val sealed = cipher.iv + cipher.doFinal(token.encodeToByteArray())
        return Base64.encodeToString(sealed, Base64.NO_WRAP)
    }

    fun decrypt(sealed: String): String? = try {
        val bytes = Base64.decode(sealed, Base64.NO_WRAP)
        val nonce = 12
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, key() ?: return null, GCMParameterSpec(TAG_BITS, bytes, 0, nonce))
        cipher.doFinal(bytes, nonce, bytes.size - nonce).decodeToString()
    } catch (_: GeneralSecurityException) {
        null
    }

    private fun key() =
        KeyStore.getInstance(STORE).apply { load(null) }.getKey(ALIAS, null) as SecretKey?

    private fun newKey(): SecretKey = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE).run {
        init(
            KeyGenParameterSpec.Builder(
                ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        generateKey()
    }
}
