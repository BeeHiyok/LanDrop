package com.landrop.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import java.util.concurrent.ConcurrentHashMap

/** Keeps the Rust core, incoming listener and repeatable transfers alive after the Activity is backgrounded. */
internal class TransferService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var handle = 0L

    override fun onCreate() {
        super.onCreate()
        handle = RuntimeOwner.acquire(application)
        createChannel()
        startForeground(NOTIFICATION_ID, notification("LanDrop 正在后台等待/传输"))
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_PUMP) {
            val id = intent.getStringExtra(EXTRA_ID) ?: return START_STICKY
            val selection = pending.remove(id) ?: return START_STICKY
            scope.launch {
                try {
                    application.contentResolver.sendApproved(handle, id, selection)
                } catch (_: CancellationException) {
                    Native.nativeCancel(handle, id)
                } catch (error: Exception) {
                    android.util.Log.w("LanDrop", "后台文档传输失败: ${error.javaClass.simpleName}")
                    Native.nativeCancel(handle, id)
                }
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        scope.coroutineContext.cancel()
        RuntimeOwner.release(handle)
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "LanDrop 传输", NotificationManager.IMPORTANCE_LOW)
        )
    }

    private fun notification(text: String): Notification =
        NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(com.landrop.android.R.drawable.ic_transfer)
            .setContentTitle("LanDrop")
            .setContentText(text)
            .setOngoing(true)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .build()

    companion object {
        private const val ACTION_PUMP = "com.landrop.android.action.PUMP"
        private const val EXTRA_ID = "transfer_id"
        private const val CHANNEL = "landrop_transfer"
        private const val NOTIFICATION_ID = 0x4c44
        private val pending = ConcurrentHashMap<String, Selection>()
        private val active = ConcurrentHashMap<String, Boolean>()

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, TransferService::class.java))
        }

        fun submit(context: Context, handle: Long, id: String, selection: Selection) {
            if (active.putIfAbsent(id, true) != null) return
            pending[id] = selection
            start(context)
            val intent = Intent(context, TransferService::class.java)
                .setAction(ACTION_PUMP)
                .putExtra(EXTRA_ID, id)
            ContextCompat.startForegroundService(context, intent)
        }

        fun cancel(id: String) {
            pending.remove(id)
            active.remove(id)
        }
    }
}
