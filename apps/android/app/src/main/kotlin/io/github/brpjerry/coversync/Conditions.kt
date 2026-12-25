package io.github.brpjerry.coversync

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.BatteryManager
import androidx.core.content.getSystemService
import io.github.brpjerry.coversync.engine.Status
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map

/** When this phone may sync by itself: its settings in Sync setup on the server. */
data class Terms(val unmeteredOnly: Boolean, val chargingOnly: Boolean)

val Status.terms get() = Terms(unmeteredOnly, chargingOnly)

/** The phone's network and power, as they change. */
class Conditions(private val context: Context) {
    fun allow(terms: Terms): Flow<Boolean> = combine(connection, charging) { connection, charging ->
        connection != null && (connection.unmetered || !terms.unmeteredOnly) && (charging || !terms.chargingOnly)
    }.distinctUntilChanged()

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
        // The callback only hears of a network there is.
        if (networks.activeNetwork == null) trySend(null)
        networks.registerDefaultNetworkCallback(callback)
        awaitClose { networks.unregisterNetworkCallback(callback) }
    }

    private val charging: Flow<Boolean> = callbackFlow {
        val battery = context.getSystemService<BatteryManager>()!!
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                trySend(intent.action == Intent.ACTION_POWER_CONNECTED)
            }
        }
        val changes = IntentFilter(Intent.ACTION_POWER_CONNECTED).apply { addAction(Intent.ACTION_POWER_DISCONNECTED) }
        context.registerReceiver(receiver, changes)
        trySend(battery.isCharging)
        awaitClose { context.unregisterReceiver(receiver) }
    }
}
