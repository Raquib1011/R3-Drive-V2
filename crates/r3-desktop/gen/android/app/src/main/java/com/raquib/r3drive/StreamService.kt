package com.raquib.r3drive

import android.app.Service
import android.content.Intent
import android.os.Binder
import android.os.IBinder

/**
 * Does nothing itself. The player runs in its own process and streams from
 * the app's main process (the streaming proxy lives there). While a film
 * plays, the player stays bound to this service, which tells Android the
 * main process is as important as the player, so it isn't stopped to free
 * memory mid-film. Not exported: other apps can't bind to it.
 */
class StreamService : Service() {
  private val binder = Binder()

  override fun onBind(intent: Intent?): IBinder = binder
}
