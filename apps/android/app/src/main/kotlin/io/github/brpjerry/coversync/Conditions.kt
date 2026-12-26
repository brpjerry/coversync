package io.github.brpjerry.coversync

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Environment
import android.os.storage.StorageManager
import android.os.storage.StorageVolume
import androidx.core.content.getSystemService
import io.github.brpjerry.coversync.engine.Status
import java.io.File
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map

/** When this phone may sync by itself: its settings in Sync setup on the server. */
data class Terms(val unmeteredOnly: Boolean, val chargingOnly: Boolean)

val Status.terms get() = Terms(unmeteredOnly, chargingOnly)

/** What the phone is connected to. */
data class Phone(val online: Boolean, val unmetered: Boolean, val charging: Boolean) {
    fun allows(terms: Terms) = online && (unmetered || !terms.unmeteredOnly) && (charging || !terms.chargingOnly)
}

/** Whether the storage it's on is there: a card can be taken out and put back. */
fun File.mounted() = Environment.getExternalStorageState(this) == Environment.MEDIA_MOUNTED

/** The phone's network, power and card, as they change. */
class Conditions(private val context: Context) {
    val phone: Flow<Phone> get() = combine(connection, charging) { connection, charging ->
        Phone(connection != null, connection?.unmetered == true, charging)
    }.distinctUntilChanged()

    fun allow(terms: Terms): Flow<Boolean> = phone.map { it.allows(terms) }.distinctUntilChanged()

    /** The network in use, if there's one. */
    val networks: Flow<Network?> get() = connection.map { it?.network }.distinctUntilChanged()

    private data class Connection(val network: Network, val unmetered: Boolean)

    private val connection: Flow<Connection?> = callbackFlow {
        val networks = context.getSystemService<ConnectivityManager>()!!
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onCapabilitiesChanged(network: Network, now: NetworkCapabilities) {
                trySend(Connection(network, now.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)))
            }

            override fun onLost(network: Network) {
                trySend(null)
            }
        }
        networks.registerDefaultNetworkCallback(callback)
        // The callback only hears of a network there is.
        if (networks.activeNetwork == null) trySend(null)
        awaitClose { networks.unregisterNetworkCallback(callback) }
    }

    /** Whether [folder] is [mounted]. */
    fun mounted(folder: File): Flow<Boolean> = callbackFlow {
        val storage = context.getSystemService<StorageManager>()!!
        fun look() = trySend(folder.mounted())
        val callback = object : StorageManager.StorageVolumeCallback() {
            override fun onStateChanged(volume: StorageVolume) {
                look()
            }
        }
        storage.registerStorageVolumeCallback(context.mainExecutor, callback)
        look()
        awaitClose { storage.unregisterStorageVolumeCallback(callback) }
    }.distinctUntilChanged()

    /** Whether it's plugged in. Android itself speaks of charging only a while later. */
    private val charging: Flow<Boolean> = callbackFlow {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                trySend(intent.pluggedIn)
            }
        }
        // The last one, which an app in the background may not be sent for long.
        val last = context.registerReceiver(receiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        trySend(last?.pluggedIn == true)
        awaitClose { context.unregisterReceiver(receiver) }
    }

    private val Intent.pluggedIn get() = getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0
}
