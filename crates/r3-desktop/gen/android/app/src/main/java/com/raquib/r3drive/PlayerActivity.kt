package com.raquib.r3drive

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.ActivityInfo
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.os.IBinder
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.annotation.OptIn
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.ErrorMessageProvider
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Tracks
import androidx.media3.common.TrackSelectionParameters
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.extractor.DefaultExtractorsFactory
import androidx.media3.ui.PlayerView

/**
 * R3-Drive's own player, so MKV films with Dolby or DTS sound play without
 * another app. Media3 ExoPlayer reads the file (MP4, MKV, WebM, AVI, TS,
 * MP3, FLAC, ...); the phone's hardware decodes the picture; sound formats
 * the phone can't decode (AC-3, E-AC-3, DTS, TrueHD, ...) go to an FFmpeg
 * audio decoder bundled with the app.
 *
 * It only ever plays links from the app's own streaming proxy on this phone
 * (http://127.0.0.1:<port>/v/<random token>/<name>). Not exported, and it
 * runs in its own process (see AndroidManifest.xml), apart from the
 * process that holds the logins.
 */
@OptIn(UnstableApi::class)
class PlayerActivity : ComponentActivity() {

  companion object {
    const val EXTRA_URL = "url"
    const val EXTRA_TITLE = "title"
    private const val STATE_POSITION = "position"
    private const val STATE_PLAYING = "playing"

    /** A link to this app's streaming proxy, the only thing the player opens. */
    fun isStreamLink(uri: Uri): Boolean =
      uri.scheme == "http" &&
        uri.host == "127.0.0.1" &&
        uri.port in 1..65535 &&
        uri.userInfo == null &&
        (uri.encodedPath ?: "").startsWith("/v/")
  }

  private lateinit var uri: Uri
  private var title = ""
  private lateinit var view: PlayerView
  private lateinit var topBar: LinearLayout
  private var player: ExoPlayer? = null
  private var position = 0L
  private var playWhenReady = true
  private var trackChoices: TrackSelectionParameters? = null
  private var warnedNoSound = false
  private var bound = false
  private val keepAlive = object : ServiceConnection {
    override fun onServiceConnected(name: ComponentName?, service: IBinder?) {}
    override fun onServiceDisconnected(name: ComponentName?) {}
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val link = Uri.parse(intent.getStringExtra(EXTRA_URL) ?: "")
    if (!isStreamLink(link)) {
      finish()
      return
    }
    uri = link
    title = (intent.getStringExtra(EXTRA_TITLE) ?: "").take(200)
    savedInstanceState?.let {
      position = it.getLong(STATE_POSITION, 0L)
      playWhenReady = it.getBoolean(STATE_PLAYING, true)
    }
    setContentView(buildLayout())
    goFullScreen()
  }

  override fun onStart() {
    super.onStart()
    if (!::uri.isInitialized) return
    // Keep the main process (the streaming proxy) alive while this plays.
    bound = bindService(
      Intent(this, StreamService::class.java),
      keepAlive,
      Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT
    )
    startPlayer()
  }

  override fun onStop() {
    super.onStop()
    stopPlayer()
    if (bound) {
      unbindService(keepAlive)
      bound = false
    }
  }

  override fun onSaveInstanceState(outState: Bundle) {
    super.onSaveInstanceState(outState)
    player?.let {
      position = it.currentPosition
      playWhenReady = it.playWhenReady
    }
    outState.putLong(STATE_POSITION, position)
    outState.putBoolean(STATE_PLAYING, playWhenReady)
  }

  private fun dp(v: Int): Int =
    TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), resources.displayMetrics).toInt()

  private fun buildLayout(): View {
    val root = FrameLayout(this)
    root.setBackgroundColor(Color.BLACK)

    view = PlayerView(this).apply {
      setShowBuffering(PlayerView.SHOW_BUFFERING_ALWAYS)
      setShowSubtitleButton(true)
      setShowNextButton(false)
      setShowPreviousButton(false)
      setShowFastForwardButton(true)
      setShowRewindButton(true)
      setErrorMessageProvider(ErrorMessageProvider<PlaybackException> { e ->
        android.util.Pair.create(0, explain(e))
      })
    }
    root.addView(view, FrameLayout.LayoutParams(-1, -1))

    // Back arrow and the file name, shown and hidden with the controls.
    topBar = LinearLayout(this).apply {
      orientation = LinearLayout.HORIZONTAL
      gravity = Gravity.CENTER_VERTICAL
      background = GradientDrawable(
        GradientDrawable.Orientation.TOP_BOTTOM,
        intArrayOf(Color.argb(170, 0, 0, 0), Color.TRANSPARENT)
      )
    }
    val back = ImageButton(this).apply {
      setImageResource(R.drawable.ic_back)
      setBackgroundColor(Color.TRANSPARENT)
      contentDescription = "Close player"
      setPadding(dp(12), dp(12), dp(12), dp(12))
      setOnClickListener { finish() }
    }
    val name = TextView(this).apply {
      text = title
      setTextColor(Color.WHITE)
      textSize = 16f
      maxLines = 1
      ellipsize = TextUtils.TruncateAt.END
    }
    topBar.addView(back, LinearLayout.LayoutParams(dp(48), dp(48)))
    topBar.addView(name, LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = dp(16) })
    root.addView(topBar, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
    view.setControllerVisibilityListener(PlayerView.ControllerVisibilityListener { visibility ->
      topBar.visibility = visibility
    })

    // Keep the back arrow clear of a camera cutout or a status bar pulled down.
    ViewCompat.setOnApplyWindowInsetsListener(topBar) { v, insets ->
      val cut = insets.getInsets(WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.systemBars())
      v.setPadding(cut.left + dp(4), cut.top + dp(4), cut.right + dp(4), dp(24))
      insets
    }
    return root
  }

  private fun goFullScreen() {
    WindowCompat.setDecorFitsSystemWindows(window, false)
    WindowInsetsControllerCompat(window, window.decorView).apply {
      hide(WindowInsetsCompat.Type.systemBars())
      systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    }
  }

  private fun startPlayer() {
    if (player != null) return
    // Use the phone's own decoders first, FFmpeg for sound formats it lacks.
    val renderers = DefaultRenderersFactory(this)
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
      .setContentType(C.AUDIO_CONTENT_TYPE_MOVIE)
      .build()
    val p = ExoPlayer.Builder(this, renderers)
      .setMediaSourceFactory(DefaultMediaSourceFactory(http, extractors))
      .setAudioAttributes(audio, /* handleAudioFocus= */ true)
      .setHandleAudioBecomingNoisy(true) // headphones unplugged: pause
      .setSeekBackIncrementMs(10_000)
      .setSeekForwardIncrementMs(10_000)
      .build()
    trackChoices?.let { p.trackSelectionParameters = it }
    p.addListener(listener)
    val item = MediaItem.Builder()
      .setUri(uri)
      .setMediaMetadata(MediaMetadata.Builder().setTitle(title).build())
      .build()
    p.setMediaItem(item, position)
    p.playWhenReady = playWhenReady
    p.prepare()
    view.player = p
    player = p
  }

  private fun stopPlayer() {
    val p = player ?: return
    position = p.currentPosition
    playWhenReady = p.playWhenReady
    trackChoices = p.trackSelectionParameters
    p.removeListener(listener)
    view.player = null
    p.release()
    player = null
    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
  }

  private val listener = object : Player.Listener {
    override fun onIsPlayingChanged(isPlaying: Boolean) {
      if (isPlaying) {
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      } else {
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      }
    }

    override fun onVideoSizeChanged(videoSize: VideoSize) {
      if (videoSize.width == 0 || videoSize.height == 0) return
      val wide = videoSize.width * videoSize.pixelWidthHeightRatio > videoSize.height
      requestedOrientation =
        if (wide) ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
    }

    override fun onTracksChanged(tracks: Tracks) {
      if (!tracks.containsType(C.TRACK_TYPE_VIDEO) && tracks.containsType(C.TRACK_TYPE_AUDIO)) {
        // Music: nothing to watch, so keep the controls on screen.
        view.controllerShowTimeoutMs = 0
        view.controllerHideOnTouch = false
        view.showController()
      }
      if (!warnedNoSound && tracks.containsType(C.TRACK_TYPE_AUDIO) && !tracks.isTypeSupported(C.TRACK_TYPE_AUDIO)) {
        warnedNoSound = true
        Toast.makeText(
          this@PlayerActivity,
          "This file's sound format can't be played here. Try \"Open in another app\".",
          Toast.LENGTH_LONG
        ).show()
      }
    }
  }

  /** Words for the error shown in the middle of the player. */
  private fun explain(e: PlaybackException): String = when (e.errorCode) {
    PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS ->
      "This link has stopped working (the folder was left, or the PC stopped sharing). Go back, open the folder again and tap Play."
    in 2000..2999 ->
      "Lost the connection to the PC. Check the Wi-Fi, then tap play to try again."
    in 3000..3999 ->
      "This file isn't a format R3-Drive can read, or it's damaged. Try \"Open in another app\"."
    in 4000..4999 ->
      "This phone can't decode this video. Try \"Open in another app\", or Download it."
    else ->
      "Couldn't play this file (${e.errorCodeName})."
  }
}
