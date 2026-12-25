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
 * Syncs with the app closed. Android runs it for ten minutes at most, enough
 * for tens of gigabytes; a longer sync goes on the next time.
 */
class AutoSync(context: Context, parameters: WorkerParameters) : CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result = withContext(Dispatchers.Main) {
        (applicationContext as App).syncer.syncIfDue()
        // A failure waits for the next check, too.
        Result.success()
    }

    companion object {
        private const val NAME = "auto-sync"
        private const val MINUTES = 15L // the least Android allows

        /** Checks from now on: on the device's terms, or on unmetered networks until those are known. */
        fun schedule(context: Context, terms: Terms? = null) {
            val constraints = Constraints.Builder()
                .setRequiredNetworkType(
                    if (terms?.unmeteredOnly == false) NetworkType.CONNECTED else NetworkType.UNMETERED,
                )
                .setRequiresCharging(terms?.chargingOnly == true)
                .build()
            val check = PeriodicWorkRequestBuilder<AutoSync>(MINUTES, TimeUnit.MINUTES)
                .setConstraints(constraints)
                .build()
            val policy = if (terms == null) ExistingPeriodicWorkPolicy.KEEP else ExistingPeriodicWorkPolicy.UPDATE
            WorkManager.getInstance(context).enqueueUniquePeriodicWork(NAME, policy, check)
        }

        fun cancel(context: Context) {
            WorkManager.getInstance(context).cancelUniqueWork(NAME)
        }
    }
}
