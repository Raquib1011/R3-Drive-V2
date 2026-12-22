package com.raquib.r3drive

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

/**
 * Keeps the app going while files are saved or sent, also with the screen
 * off, and shows how far it is. The work itself is done in Rust
 * (src/transfers.rs); this only holds a notification, the processor and the
 * Wi-Fi awake, and lets go of them when the last file is done.
 *
 * Everything here happens on the main thread.
 */
class TransferService : Service() {

  class Progress(val active: Int, val name: String, val done: Long, val total: Long)

  companion object {
    private const val CHANNEL = "transfers"
    private const val ID = 7

    private var now = Progress(0, "", 0, 0)
    private var service: TransferService? = null
    private var starting = false

    fun show(context: Context, progress: Progress) {
      now = progress
      val running = service
      when {
        running != null && progress.active > 0 -> running.update()
        running != null -> running.finish()
        progress.active > 0 && !starting -> try {
          starting = true
          ContextCompat.startForegroundService(context, Intent(context, TransferService::class.java))
        } catch (_: IllegalStateException) {
          // Android only allows this while the app is on screen. The files
          // still go on for as long as the app may run.
          starting = false
        }
      }
    }
  }

  private var cpu: PowerManager.WakeLock? = null
  private var wifi: WifiManager.WifiLock? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    service = this
    starting = false
    val manager = getSystemService(NotificationManager::class.java)
    manager.createNotificationChannel(
      NotificationChannel(CHANNEL, "Saving and sending files", NotificationManager.IMPORTANCE_LOW)
    )
    try {
      ServiceCompat.startForeground(this, ID, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
    } catch (_: IllegalStateException) {
      finish() // today's time for this is used up (Android 15 allows 6 hours)
      return START_NOT_STICKY
    }
    if (now.active == 0) finish() else hold()
    return START_NOT_STICKY
  }

  private fun update() {
    getSystemService(NotificationManager::class.java).notify(ID, notification())
    hold()
  }

  private fun hold() {
    // Only for ten minutes at a time, renewed while something moves.
    val lock = cpu ?: getSystemService(PowerManager::class.java)
      .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "R3-Drive:transfers")
      .apply { setReferenceCounted(false) }
      .also { cpu = it }
    lock.acquire(10 * 60 * 1000L)
    if (wifi == null) {
      @Suppress("DEPRECATION")
      wifi = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
        .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "R3-Drive:transfers")
        .apply {
          setReferenceCounted(false)
          acquire()
        }
    }
  }

  private fun notification(): Notification {
    val p = now
    val open = PendingIntent.getActivity(
      this,
      0,
      Intent(this, MainActivity::class.java),
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
    val title = if (p.active > 1) "${p.name} and ${p.active - 1} more" else p.name
    val percent = if (p.total > 0) (p.done * 100 / p.total).toInt().coerceIn(0, 100) else 0
    return NotificationCompat.Builder(this, CHANNEL)
      .setSmallIcon(android.R.drawable.stat_sys_download)
      .setContentTitle(title)
      .setContentText(if (p.total > 0) "$percent%" else "Starting…")
      .setProgress(100, percent, p.total == 0L)
      .setContentIntent(open)
      .setOngoing(true)
      .setOnlyAlertOnce(true)
      .setCategory(NotificationCompat.CATEGORY_PROGRESS)
      .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
      .build()
  }

  private fun finish() {
    service = null
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    stopSelf()
  }

  /** Android 15 and up: this kind of work may run 6 hours a day in the background. */
  override fun onTimeout(startId: Int, fgsType: Int) = finish()

  override fun onDestroy() {
    if (service === this) service = null
    cpu?.takeIf { it.isHeld }?.release()
    wifi?.takeIf { it.isHeld }?.release()
    super.onDestroy()
  }
}
