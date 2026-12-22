package com.raquib.r3drive

import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.IBinder
import androidx.annotation.OptIn
import androidx.media3.common.MediaItem
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture

/**
 * Plays music, also with the screen off or another app in front. Android
 * shows its usual media controls (lock screen, headphones). Not exported,
 * and like the film player it only plays links from the app's own streaming
 * proxy, in the player's process, apart from the logins.
 */
@OptIn(UnstableApi::class)
class PlaybackService : MediaSessionService() {
  private var session: MediaSession? = null
  private var tracker: Tracker? = null
  private var bound = false
  private val keepAlive = object : ServiceConnection {
    override fun onServiceConnected(name: ComponentName?, service: IBinder?) {}
    override fun onServiceDisconnected(name: ComponentName?) {}
  }

  override fun onCreate() {
    super.onCreate()
    val player = Playback.player(this, music = true)
    tracker = Tracker(player)
    val open = PendingIntent.getActivity(
      this,
      0,
      Intent(this, PlayerActivity::class.java).putExtra(PlayerActivity.EXTRA_MUSIC, true),
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
    session = MediaSession.Builder(this, player).setSessionActivity(open).setCallback(callback).build()
    // Keep the main process (the streaming proxy) alive while this plays.
    bound = bindService(
      Intent(this, StreamService::class.java),
      keepAlive,
      Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT
    )
  }

  private val callback = object : MediaSession.Callback {
    /** Whoever asks, only our own stream links are played. */
    override fun onAddMediaItems(
      mediaSession: MediaSession,
      controller: MediaSession.ControllerInfo,
      mediaItems: MutableList<MediaItem>
    ): ListenableFuture<MutableList<MediaItem>> {
      val ours = mediaItems.map {
        val uri = it.requestMetadata.mediaUri
        if (uri == null || !Playback.isStreamLink(uri)) {
          return Futures.immediateFailedFuture(IllegalArgumentException("Not a stream link."))
        }
        it.buildUpon().setUri(uri).build()
      }
      return Futures.immediateFuture(ours.toMutableList())
    }
  }

  override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? = session

  override fun onDestroy() {
    tracker?.release()
    session?.run {
      player.release()
      release()
    }
    session = null
    if (bound) unbindService(keepAlive)
    super.onDestroy()
  }
}
