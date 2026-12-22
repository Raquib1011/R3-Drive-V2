package com.raquib.r3drive

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.provider.Settings
import androidx.activity.result.ActivityResult
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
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
import java.io.File
import java.io.IOException
import org.json.JSONArray
import org.json.JSONObject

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
class TransfersArgs {
  var active: Int = 0
  var name: String = ""
  var done: Long = 0
  var total: Long = 0
}

/** Files are in the app's own private folder (src/view.rs). */
@InvokeArg
class DrawArgs {
  var path: String = ""
  var out: String = ""
  var index: Int = 0
  var width: Int = 0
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

  /** Plays a list of stream links in the app's own player (PlayerActivity). */
  @Command
  fun playMedia(invoke: Invoke) {
    val args = invoke.getArgs()
    val items = args.optJSONArray("items")?.toString() ?: "[]"
    if (Playback.items(items).isEmpty()) return invoke.reject("Not a stream link.")
    val intent = Intent(activity, PlayerActivity::class.java)
      .putExtra(PlayerActivity.EXTRA_ITEMS, items)
      .putExtra(PlayerActivity.EXTRA_INDEX, args.optInt("index", 0))
      .putExtra(PlayerActivity.EXTRA_MUSIC, args.optBoolean("music", false))
    activity.startActivity(intent)
    invoke.resolve()
  }

  // ---------- looking at files ----------

  private val pdfs = Drawer(activity.applicationContext, DrawService::class.java)
  private val photos = Drawer(activity.applicationContext, PhotoService::class.java)

  private fun draw(invoke: Invoke, by: Drawer, what: Int, answer: (Bundle) -> JSObject) {
    val args = invoke.parseArgs(DrawArgs::class.java)
    val data = Bundle()
    try {
      val source = File(args.path)
      data.putParcelable(DrawService.IN, ParcelFileDescriptor.open(source, ParcelFileDescriptor.MODE_READ_ONLY))
      data.putString(DrawService.ID, source.name)
      if (args.out.isNotEmpty()) {
        val mode = ParcelFileDescriptor.MODE_WRITE_ONLY or ParcelFileDescriptor.MODE_CREATE
        data.putParcelable(DrawService.OUT, ParcelFileDescriptor.open(File(args.out), mode))
      }
    } catch (e: IOException) {
      return invoke.reject(e.message ?: "That file is gone.")
    }
    data.putInt(DrawService.PAGE, args.index)
    data.putInt(DrawService.WIDTH, args.width)
    activity.runOnUiThread {
      by.ask(what, data) { if (it == null) invoke.reject("It can't be shown.") else invoke.resolve(answer(it)) }
    }
  }

  /** Turns a photo the window can't show into a JPEG. */
  @Command
  fun photo(invoke: Invoke) = draw(invoke, photos, DrawService.PHOTO) { JSObject() }

  /** Opens a PDF: resolves with the sizes of its pages. */
  @Command
  fun pdfOpen(invoke: Invoke) = draw(invoke, pdfs, DrawService.PDF_OPEN) { b ->
    val sizes = JSONArray()
    b.getFloatArray(DrawService.SIZES)?.forEach { sizes.put(it.toDouble()) }
    JSObject().apply { put("sizes", sizes) }
  }

  /** Draws one page as a JPEG. */
  @Command
  fun pdfPage(invoke: Invoke) = draw(invoke, pdfs, DrawService.PDF_PAGE) { JSObject() }

  // ---------- saving and sending ----------

  /** How far saving and sending is; keeps the app going while there is any. */
  @Command
  fun showTransfers(invoke: Invoke) {
    val a = invoke.parseArgs(TransfersArgs::class.java)
    activity.runOnUiThread {
      if (a.active > 0) askForNotifications()
      TransferService.show(activity.applicationContext, TransferService.Progress(a.active, a.name, a.done, a.total))
      invoke.resolve()
    }
  }

  /** Once, the first time something is saved: may the app show its progress? */
  private fun askForNotifications() {
    if (Build.VERSION.SDK_INT < 33) return
    val name = Manifest.permission.POST_NOTIFICATIONS
    if (ContextCompat.checkSelfPermission(activity, name) == PackageManager.PERMISSION_GRANTED) return
    val kept = activity.getSharedPreferences("r3", Context.MODE_PRIVATE)
    if (kept.getBoolean("asked_notifications", false)) return
    kept.edit().putBoolean("asked_notifications", true).apply()
    ActivityCompat.requestPermissions(activity, arrayOf(name), 77)
  }

  /**
   * Android's own file picker, to choose files to send. The app can only
   * read what is picked there. Rust takes over the opened files.
   */
  @Command
  fun pickFiles(invoke: Invoke) {
    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT)
      .addCategory(Intent.CATEGORY_OPENABLE)
      .setType("*/*")
      .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
    try {
      startActivityForResult(invoke, intent, "filesPicked")
    } catch (_: ActivityNotFoundException) {
      invoke.reject("This phone has no file picker.")
    }
  }

  @ActivityCallback
  fun filesPicked(invoke: Invoke, result: ActivityResult) {
    val data = result.data
    val many = data?.clipData
    val picked = when {
      result.resultCode != Activity.RESULT_OK || data == null -> emptyList()
      many != null -> (0 until minOf(many.itemCount, 200)).mapNotNull { many.getItemAt(it).uri }
      else -> listOfNotNull(data.data)
    }
    // Opening one that is in the cloud can take a while.
    Thread {
      val files = JSONArray()
      for (uri in picked) {
        // Only files other apps offer, never a path (which could be this app's own).
        if (uri.scheme != "content" || uri.authority?.startsWith(activity.packageName) == true) continue
        try {
          val fd = activity.contentResolver.openFileDescriptor(uri, "r")?.detachFd() ?: continue
          files.put(JSONObject().put("fd", fd).put("name", nameOf(uri)))
        } catch (_: Exception) {
          continue
        }
      }
      invoke.resolve(JSObject().apply { put("files", files) })
    }.start()
  }

  private fun nameOf(uri: Uri): String {
    val columns = arrayOf(OpenableColumns.DISPLAY_NAME)
    return activity.contentResolver.query(uri, columns, null, null, null)?.use {
      if (it.moveToFirst()) it.getString(0) else null
    } ?: "File"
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
    if (!Playback.isStreamLink(uri)) {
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
