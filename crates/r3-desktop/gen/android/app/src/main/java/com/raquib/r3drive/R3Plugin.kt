package com.raquib.r3drive

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.result.ActivityResult
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

// Android 17 (API 37) blocks apps from the local network (the Wi-Fi the PCs
// are on) until the person allows "Nearby devices". Older versions don't have
// this permission and allow the local network anyway.
private const val LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK"
private const val LOCAL_NETWORK_SDK = 37
private const val ALIAS = "localNetwork"

@InvokeArg
class OpenMediaArgs {
  var url: String = ""
  var mime: String = "video/*"
  var title: String = ""
}

@InvokeArg
class PlayMediaArgs {
  var url: String = ""
  var title: String = ""
}

/**
 * The few things the Rust side can't do on its own on Android. Called only
 * from Rust (src/lib.rs), never straight from the web page.
 */
@TauriPlugin(permissions = [Permission(strings = [LOCAL_NETWORK], alias = ALIAS)])
class R3Plugin(private val activity: Activity) : Plugin(activity) {

  private fun stateName(): String {
    if (Build.VERSION.SDK_INT < LOCAL_NETWORK_SDK) return "granted"
    return when (getPermissionState(ALIAS)) {
      PermissionState.GRANTED -> "granted"
      PermissionState.DENIED -> "denied"
      else -> "prompt"
    }
  }

  private fun resolveState(invoke: Invoke) {
    invoke.resolve(JSObject().put("state", stateName()))
  }

  /** "granted", "prompt" (Android will ask) or "denied" (only Settings can change it). */
  @Command
  fun localNetworkState(invoke: Invoke) = resolveState(invoke)

  /** Shows Android's "Allow R3-Drive to find nearby devices?" question if it may. */
  @Command
  fun requestLocalNetwork(invoke: Invoke) {
    if (stateName() == "granted") return resolveState(invoke)
    requestPermissionForAlias(ALIAS, invoke, "localNetworkAnswered")
  }

  @PermissionCallback
  fun localNetworkAnswered(invoke: Invoke) = resolveState(invoke)

  /** The app's page in Settings, where a refused permission can be turned on. */
  @Command
  fun openAppSettings(invoke: Invoke) {
    val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
      .setData(Uri.fromParts("package", activity.packageName, null))
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    activity.startActivity(intent)
    invoke.resolve()
  }

  /**
   * Opens the camera to read the QR code on a sharing PC (ScanActivity).
   * Resolves with { content } when a code was read, { blocked: true } when
   * the camera permission is turned off, or {} when the person cancelled.
   */
  @Command
  fun scanQr(invoke: Invoke) {
    startActivityForResult(invoke, Intent(activity, ScanActivity::class.java), "scanFinished")
  }

  @ActivityCallback
  fun scanFinished(invoke: Invoke, result: ActivityResult) {
    val out = JSObject()
    when (result.resultCode) {
      Activity.RESULT_OK -> out.put("content", result.data?.getStringExtra(ScanActivity.EXTRA_TEXT) ?: "")
      ScanActivity.RESULT_CAMERA_BLOCKED -> out.put("blocked", true)
      ScanActivity.RESULT_CAMERA_ERROR ->
        return invoke.reject(result.data?.getStringExtra(ScanActivity.EXTRA_ERROR) ?: "The camera couldn't start.")
    }
    invoke.resolve(out)
  }

  /** Plays a stream link in the app's own player (PlayerActivity). */
  @Command
  fun playMedia(invoke: Invoke) {
    val args = invoke.parseArgs(PlayMediaArgs::class.java)
    if (!PlayerActivity.isStreamLink(Uri.parse(args.url))) {
      return invoke.reject("Not a stream link.")
    }
    val intent = Intent(activity, PlayerActivity::class.java)
      .putExtra(PlayerActivity.EXTRA_URL, args.url)
      .putExtra(PlayerActivity.EXTRA_TITLE, args.title.take(200))
    activity.startActivity(intent)
    invoke.resolve()
  }

  /**
   * Hands a stream link to another app (VLC and the like), letting the
   * person choose which. Only links to the app's own streaming proxy on this
   * phone are accepted; each names one file behind a random token.
   */
  @Command
  fun openMedia(invoke: Invoke) {
    val args = invoke.parseArgs(OpenMediaArgs::class.java)
    val uri = Uri.parse(args.url)
    if (!PlayerActivity.isStreamLink(uri)) {
      return invoke.reject("Not a stream link.")
    }
    val mime = if (Regex("^(video|audio)/[a-z0-9.+*-]+$").matches(args.mime)) args.mime else "video/*"
    val view = Intent(Intent.ACTION_VIEW)
      .setDataAndType(uri, mime)
      .putExtra("title", args.title.take(200))
    val chooser = Intent.createChooser(view, "Play with").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
      activity.startActivity(chooser)
      invoke.resolve()
    } catch (e: ActivityNotFoundException) {
      invoke.reject("No video app found. Install VLC from the Play Store, then try again.")
    }
  }

  /** Back on the first screen: leave the app the way Android's back button does. */
  @Command
  fun moveToBack(invoke: Invoke) {
    activity.moveTaskToBack(true)
    invoke.resolve()
  }
}
