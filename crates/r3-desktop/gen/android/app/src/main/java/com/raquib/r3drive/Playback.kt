package com.raquib.r3drive

import android.content.Context
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.extractor.DefaultExtractorsFactory
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject

/** What films (PlayerActivity) and music (PlaybackService) have in common. */
@OptIn(UnstableApi::class)
object Playback {
  private const val REPORT = "report"
  private const val START = "start"
  private const val NEXT = "next"

  private fun isOurs(uri: Uri, path: String): Boolean =
    uri.scheme == "http" &&
      uri.host == "127.0.0.1" &&
      uri.port in 1..65535 &&
      uri.userInfo == null &&
      (uri.encodedPath ?: "").startsWith(path)

  /** A link to this app's streaming proxy, the only thing ever played. */
  fun isStreamLink(uri: Uri): Boolean = isOurs(uri, "/v/")

  /** The list made in src/lib.rs (play_native). Anything but our own links is left out. */
  fun items(json: String): List<MediaItem> {
    val list = JSONArray(json)
    return (0 until list.length()).mapNotNull { item(list.getJSONObject(it)) }
  }

  private fun item(o: JSONObject): MediaItem? {
    val uri = Uri.parse(o.optString("url"))
    if (!isStreamLink(uri)) return null
    val extras = Bundle().apply {
      putString(REPORT, o.optString("report"))
      putLong(START, o.optLong("start", 0L))
      putBoolean(NEXT, o.optBoolean("next", false))
    }
    val subs = o.optJSONArray("subs") ?: JSONArray()
    val subtitles = (0 until subs.length()).mapNotNull { i ->
      val s = subs.getJSONObject(i)
      val link = Uri.parse(s.optString("url"))
      if (!isStreamLink(link)) return@mapNotNull null
      MediaItem.SubtitleConfiguration.Builder(link)
        .setMimeType(s.optString("mime"))
        .setLanguage(s.optString("lang").ifEmpty { null })
        .setLabel(s.optString("label"))
        .setSelectionFlags(if (i == 0) C.SELECTION_FLAG_DEFAULT else 0)
        .build()
    }
    return MediaItem.Builder()
      .setMediaId(uri.toString())
      .setUri(uri)
      // A session hands items on without their link: it is kept here too.
      .setRequestMetadata(MediaItem.RequestMetadata.Builder().setMediaUri(uri).build())
      .setSubtitleConfigurations(subtitles)
      .setMediaMetadata(MediaMetadata.Builder().setTitle(o.optString("title").take(200)).setExtras(extras).build())
      .build()
  }

  fun startOf(item: MediaItem?): Long = item?.mediaMetadata?.extras?.getLong(START) ?: 0L

  fun goesOn(item: MediaItem?): Boolean = item?.mediaMetadata?.extras?.getBoolean(NEXT) ?: false

  fun reportLink(item: MediaItem?): String? =
    item?.mediaMetadata?.extras?.getString(REPORT)?.takeIf { isOurs(Uri.parse(it), "/w/") }

  fun player(context: Context, music: Boolean): ExoPlayer {
    // Use the phone's own decoders first, FFmpeg for sound formats it lacks.
    val renderers = DefaultRenderersFactory(context)
      .setExtensionRendererMode(DefaultRenderersFactory.EXTENSION_RENDERER_MODE_ON)
      .setEnableDecoderFallback(true)
    // Plain HTTP to 127.0.0.1 only; never follow a redirect to another scheme.
    val http = DefaultHttpDataSource.Factory()
      .setUserAgent("R3-Drive")
      .setAllowCrossProtocolRedirects(false)
      .setConnectTimeoutMs(15_000)
      .setReadTimeoutMs(30_000)
    // Lets MP3 and similar files without a seek table be seeked too.
    val extractors = DefaultExtractorsFactory().setConstantBitrateSeekingEnabled(true)
    val audio = AudioAttributes.Builder()
      .setUsage(C.USAGE_MEDIA)
      .setContentType(if (music) C.AUDIO_CONTENT_TYPE_MUSIC else C.AUDIO_CONTENT_TYPE_MOVIE)
      .build()
    return ExoPlayer.Builder(context, renderers)
      .setMediaSourceFactory(DefaultMediaSourceFactory(http, extractors))
      .setAudioAttributes(audio, /* handleAudioFocus= */ true)
      .setHandleAudioBecomingNoisy(true) // headphones unplugged: pause
      // Music goes on with the screen off: keep the processor and Wi-Fi awake.
      .setWakeMode(if (music) C.WAKE_MODE_NETWORK else C.WAKE_MODE_NONE)
      .setSeekBackIncrementMs(10_000)
      .setSeekForwardIncrementMs(10_000)
      .build()
  }
}

/**
 * Tells the app how far each film got ("continue watching"), starts the next
 * one where it was left, and stops at the end of a film that isn't followed
 * by another episode.
 */
@OptIn(UnstableApi::class)
class Tracker(private val player: ExoPlayer, private val onContinue: (Long) -> Unit = {}) : Player.Listener {
  private val clock = Handler(player.applicationLooper)
  private val net = Executors.newSingleThreadExecutor()
  private val left = HashMap<String, Long>()
  private var duration = 0L
  private var ticks = 0

  private val tick = object : Runnable {
    override fun run() {
      if (player.isPlaying) {
        noteDuration()
        if (++ticks % 10 == 0) reportNow()
      }
      clock.postDelayed(this, 1000)
    }
  }

  init {
    player.addListener(this)
    clock.postDelayed(tick, 1000)
  }

  private fun noteDuration() {
    if (player.duration != C.TIME_UNSET) duration = player.duration
  }

  fun reportNow() {
    noteDuration()
    report(player.currentMediaItem, player.currentPosition)
  }

  private fun report(item: MediaItem?, position: Long) {
    val link = Playback.reportLink(item) ?: return
    if (duration <= 0 || position < 0) return
    val at = minOf(position, duration)
    left[item!!.mediaId] = if (at > duration * 95 / 100) 0L else at
    val body = "$at $duration".toByteArray()
    net.execute {
      try {
        val c = URL(link).openConnection() as HttpURLConnection
        c.requestMethod = "POST"
        c.connectTimeout = 3000
        c.readTimeout = 3000
        c.doOutput = true
        c.setFixedLengthStreamingMode(body.size)
        c.outputStream.use { it.write(body) }
        c.responseCode
        c.disconnect()
      } catch (_: Exception) {
        // Not worth disturbing the film for.
      }
    }
  }

  override fun onIsPlayingChanged(isPlaying: Boolean) {
    if (!isPlaying && player.playbackState != Player.STATE_IDLE) reportNow()
  }

  override fun onPlaybackStateChanged(state: Int) {
    if (state == Player.STATE_READY) noteDuration()
  }

  override fun onPositionDiscontinuity(old: Player.PositionInfo, new: Player.PositionInfo, reason: Int) {
    if (old.mediaItemIndex != new.mediaItemIndex) {
      report(old.mediaItem, old.positionMs)
      duration = 0L
    }
  }

  override fun onMediaItemTransition(item: MediaItem?, reason: Int) {
    player.pauseAtEndOfMediaItems = !Playback.goesOn(item)
    val moved = reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO || reason == Player.MEDIA_ITEM_TRANSITION_REASON_SEEK
    if (!moved || item == null) return
    val from = left[item.mediaId] ?: Playback.startOf(item)
    if (from > 0 && player.currentPosition < 2000) {
      player.seekTo(from)
      onContinue(from)
    }
  }

  fun release() {
    clock.removeCallbacks(tick)
    if (player.playbackState != Player.STATE_IDLE) reportNow()
    player.removeListener(this)
    net.shutdown()
  }
}
