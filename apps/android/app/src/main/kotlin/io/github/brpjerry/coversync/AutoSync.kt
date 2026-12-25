package io.github.brpjerry.coversync

import android.content.Context
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Syncs with the app closed. Android runs it for ten minutes at most; a longer
 * sync goes on the next time.
 */
class AutoSync(context: Context, parameters: WorkerParameters) : CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result = withContext(Dispatchers.Main) {
        val app = applicationContext as App
        app.syncer.syncIfDue()
        // For when the app is opened next, the server maybe out of reach.
        if (!app.store.filesRead) app.library.refresh()
        // A failure waits for the next check, too.
        Result.success()
    }

    companion object {
        private const val NAME = "auto-sync"
        private const val MINUTES = 15L // the least Android allows

        /**
         * Checks from now on. The device's terms are for the sync alone: a check
         * held back by the old ones would never hear of new ones.
         */
        fun schedule(context: Context) {
            val constraints = Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
            val check = PeriodicWorkRequestBuilder<AutoSync>(MINUTES, TimeUnit.MINUTES)
                .setConstraints(constraints)
                .build()
            WorkManager.getInstance(context)
                .enqueueUniquePeriodicWork(NAME, ExistingPeriodicWorkPolicy.KEEP, check)
        }

        fun cancel(context: Context) {
            WorkManager.getInstance(context).cancelUniqueWork(NAME)
        }
    }
}
