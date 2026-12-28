package io.github.brpjerry.coversync

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.content.getSystemService
import io.github.brpjerry.coversync.engine.Reason
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.sample
import kotlinx.coroutines.launch

/** Keeps a sync going, and the phone awake for it, with the app out of sight. */
class SyncService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val syncer get() = (application as App).syncer
    private var syncing: Job? = null

    /** The last start: one that comes as a sync ends keeps the service going for another. */
    private var started = 0

    override fun onCreate() {
        getSystemService<NotificationManager>()!!.createNotificationChannel(
            NotificationChannel(CHANNEL, "Syncing", NotificationManager.IMPORTANCE_LOW),
        )
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        started = startId
        if (intent?.action == STOP) {
            syncer.stop(Stopped.BY_USER)
            if (syncing?.isActive != true) stopSelf(startId)
            return START_NOT_STICKY
        }
        val now = notification(syncer.running.value ?: Running())
        startForeground(NOTIFICATION, now, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        if (syncing?.isActive != true) {
            val reason = Reason.entries[intent?.getIntExtra(REASON, 0) ?: 0]
            val terms = intent?.takeIf { it.hasExtra(UNMETERED) }
                ?.run { Terms(getBooleanExtra(UNMETERED, true), getBooleanExtra(CHARGING, false)) }
            syncing = scope.launch { sync(reason, terms) }
        }
        return START_NOT_STICKY
    }

    @OptIn(FlowPreview::class)
    private suspend fun sync(reason: Reason, terms: Terms?) {
        val awake = getSystemService<PowerManager>()!!
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "coversync:sync")
        awake.acquire(LIMIT.inWholeMilliseconds)
        val shown = scope.launch {
            val notifications = getSystemService<NotificationManager>()!!
            syncer.running.filterNotNull().sample(1.seconds).collect {
                notifications.notify(NOTIFICATION, notification(it))
            }
        }
        try {
            syncer.sync(reason, terms)
        } finally {
            shown.cancel()
            awake.release()
            stopSelf(started)
        }
    }

    /** Android's time for such services is up: [LIMIT] a day. The next sync carries on. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        syncer.stop(Stopped.OTHERWISE)
        stopSelf()
    }

    override fun onDestroy() {
        scope.cancel()
    }

    private fun notification(running: Running): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        val stop = PendingIntent.getService(
            this, 0, Intent(this, SyncService::class.java).setAction(STOP), PendingIntent.FLAG_IMMUTABLE,
        )
        val fraction = running.fraction
        val copying = running.progress?.takeIf { fraction != null }
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_sync)
            .setContentTitle(copying?.let { "Syncing ${count(it.files)} of ${files(it.filesTotal)}" } ?: running.doing())
            .setContentText(
                copying?.let {
                    "${size(this, it.bytes)} of ${size(this, it.bytesTotal)}" +
                        if (it.rate > 0u) ", ${size(this, it.rate)}/s" else ""
                },
            )
            .setProgress(PROGRESS_STEPS, ((fraction ?: 0f) * PROGRESS_STEPS).toInt(), fraction == null)
            .setContentIntent(open)
            .addAction(0, "Stop", stop)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .build()
    }

    companion object {
        private const val STOP = "stop"
        private const val CHANNEL = "sync"
        private const val NOTIFICATION = 1
        private const val PROGRESS_STEPS = 1000
        private val LIMIT = 6.hours

        private const val REASON = "reason"
        private const val UNMETERED = "unmetered"
        private const val CHARGING = "charging"

        /** Only with the app in sight, as Android has it. */
        fun start(context: Context, reason: Reason = Reason.USER, terms: Terms? = null) {
            val intent = Intent(context, SyncService::class.java).putExtra(REASON, reason.ordinal)
            if (terms != null) intent.putExtra(UNMETERED, terms.unmeteredOnly).putExtra(CHARGING, terms.chargingOnly)
            ContextCompat.startForegroundService(context, intent)
        }
    }
}
