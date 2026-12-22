package com.raquib.r3drive

import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.pdf.PdfRenderer
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.RemoteException
import android.os.SystemClock
import java.io.FileInputStream
import java.io.FileOutputStream
import java.nio.channels.FileChannel
import kotlin.math.max
import kotlin.math.sqrt

/**
 * Draws PDF pages in an isolated process: no network, no files, none of the
 * app's permissions. It only gets the opened PDF and an opened file to write
 * the picture to. A PDF made to break the reader breaks into an empty room.
 */
open class DrawService : Service() {

  companion object {
    const val PHOTO = 1
    const val PDF_OPEN = 2
    const val PDF_PAGE = 3

    const val IN = "in"
    const val OUT = "out"
    const val ID = "id"
    const val PAGE = "page"
    const val WIDTH = "width"
    /** Width and height of each page, one after the other. */
    const val SIZES = "sizes"

    private const val TOO_LONG_MS = 25_000L
    private const val MAX_PAGES = 5000
    private const val MAX_PIXELS = 20_000_000.0
    private const val MAX_PHOTO_SIDE = 4096
  }

  private val worker = HandlerThread("draw")
  private val main = Handler(Looper.getMainLooper())
  private lateinit var messenger: Messenger
  private var pdf: PdfRenderer? = null
  private var pdfId = ""

  /** A file that keeps the reader busy forever ends this process, nothing else. */
  private val giveUp = Runnable { Process.killProcess(Process.myPid()) }

  override fun onCreate() {
    super.onCreate()
    worker.start()
    messenger = Messenger(Handler(worker.looper) { answer(it); true })
  }

  override fun onBind(intent: Intent?): IBinder = messenger.binder

  override fun onDestroy() {
    worker.quitSafely()
    super.onDestroy()
  }

  private fun answer(m: Message) {
    val reply = Message.obtain(null, m.what, m.arg1, 0)
    main.postDelayed(giveUp, TOO_LONG_MS)
    try {
      reply.data = draw(m.what, m.data)
    } catch (_: Exception) {
      reply.arg2 = 1
    } catch (_: OutOfMemoryError) {
      reply.arg2 = 1
    }
    main.removeCallbacks(giveUp)
    try {
      m.replyTo?.send(reply)
    } catch (_: RemoteException) {
      // Nobody is waiting any more.
    }
  }

  @Suppress("DEPRECATION")
  private fun file(b: Bundle, key: String): ParcelFileDescriptor? = b.getParcelable(key)

  private fun draw(what: Int, b: Bundle): Bundle {
    b.classLoader = classLoader
    val source = file(b, IN) ?: throw IllegalArgumentException("no file")
    return when (what) {
      PHOTO -> source.use { s -> photo(s, file(b, OUT)!!) }
      PDF_OPEN -> Bundle().apply { putFloatArray(SIZES, sizes(open(b.getString(ID)!!, source))) }
      PDF_PAGE -> page(open(b.getString(ID)!!, source), b.getInt(PAGE), b.getInt(WIDTH), file(b, OUT)!!)
      else -> throw IllegalArgumentException("unknown")
    }
  }

  // ---------- PDF ----------

  /** The PDF asked for last stays open: people look at one at a time. */
  private fun open(id: String, source: ParcelFileDescriptor): PdfRenderer {
    pdf?.let {
      if (pdfId == id) {
        source.close()
        return it
      }
      it.close()
      pdf = null
    }
    return PdfRenderer(source).also {
      pdf = it
      pdfId = id
    }
  }

  private fun sizes(doc: PdfRenderer): FloatArray {
    val count = minOf(doc.pageCount, MAX_PAGES)
    if (count == 0) throw IllegalArgumentException("no pages")
    val out = FloatArray(count * 2)
    val until = SystemClock.uptimeMillis() + 4000
    for (i in 0 until count) {
      if (i > 0 && SystemClock.uptimeMillis() > until) {
        // A very long one: expect the rest to be like the last.
        out[2 * i] = out[2 * i - 2]
        out[2 * i + 1] = out[2 * i - 1]
      } else {
        doc.openPage(i).use {
          out[2 * i] = it.width.toFloat()
          out[2 * i + 1] = it.height.toFloat()
        }
      }
    }
    return out
  }

  private fun page(doc: PdfRenderer, index: Int, wanted: Int, out: ParcelFileDescriptor): Bundle {
    doc.openPage(index).use { p ->
      var w = wanted.coerceIn(64, 4096).toDouble()
      var h = w * max(p.height, 1) / max(p.width, 1)
      val shrink = minOf(1.0, sqrt(MAX_PIXELS / (w * h)))
      w *= shrink
      h *= shrink
      val picture = Bitmap.createBitmap(max(w.toInt(), 1), max(h.toInt(), 1), Bitmap.Config.ARGB_8888)
      picture.eraseColor(Color.WHITE)
      p.render(picture, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
      save(picture, out)
    }
    return Bundle()
  }

  private fun save(picture: Bitmap, out: ParcelFileDescriptor) {
    FileOutputStream(out.fileDescriptor).use { picture.compress(Bitmap.CompressFormat.JPEG, 90, it) }
    out.close()
    picture.recycle()
  }

  // ---------- photos ----------

  private fun photo(source: ParcelFileDescriptor, out: ParcelFileDescriptor): Bundle {
    val picture = FileInputStream(source.fileDescriptor).use { f ->
      if (Build.VERSION.SDK_INT >= 28) {
        val bytes = f.channel.map(FileChannel.MapMode.READ_ONLY, 0, f.channel.size())
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(bytes)) { decoder, info, _ ->
          decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
          val side = max(info.size.width, info.size.height)
          if (side > MAX_PHOTO_SIDE) {
            val by = MAX_PHOTO_SIDE.toDouble() / side
            decoder.setTargetSize(max((info.size.width * by).toInt(), 1), max((info.size.height * by).toInt(), 1))
          }
        }
      } else {
        BitmapFactory.decodeFileDescriptor(source.fileDescriptor) ?: throw IllegalArgumentException("not a photo")
      }
    }
    save(picture, out)
    return Bundle()
  }
}

/**
 * Photos the app's window can't show itself (HEIC). Android decodes them with
 * its video decoder, which an isolated process may not use, so this one is
 * only a process of its own, apart from the logins.
 */
class PhotoService : DrawService()

/** Asks a DrawService, and starts and ends it as needed. Main thread only. */
class Drawer(private val context: Context, private val service: Class<out DrawService>) {
  private var remote: Messenger? = null
  private var bound = false
  private var next = 1
  private val waiting = LinkedHashMap<Int, (Bundle?) -> Unit>()
  private val unsent = ArrayList<Message>()
  private val clock = Handler(Looper.getMainLooper())
  private val rest = Runnable { if (waiting.isEmpty()) end() }

  private val replies = Messenger(Handler(Looper.getMainLooper()) { m ->
    m.data.classLoader = context.classLoader
    waiting.remove(m.arg1)?.invoke(if (m.arg2 == 0) m.data else null)
    clock.removeCallbacks(rest)
    clock.postDelayed(rest, 60_000)
    true
  })

  private val connection = object : ServiceConnection {
    override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
      remote = Messenger(binder)
      unsent.forEach(::send)
      unsent.clear()
    }

    override fun onServiceDisconnected(name: ComponentName?) = end()

    override fun onBindingDied(name: ComponentName?) = end()

    override fun onNullBinding(name: ComponentName?) = end()
  }

  /** `done` gets null if it couldn't be drawn. The files are closed here. */
  fun ask(what: Int, data: Bundle, done: (Bundle?) -> Unit) {
    val m = Message.obtain(null, what, next++, 0)
    m.data = data
    m.replyTo = replies
    waiting[m.arg1] = done
    if (!bound) {
      bound = context.bindService(Intent(context, service), connection, Context.BIND_AUTO_CREATE)
      if (!bound) return end()
    }
    if (remote == null) unsent.add(m) else send(m)
  }

  private fun send(m: Message) {
    val data = m.data
    try {
      remote?.send(m)
    } catch (_: RemoteException) {
      end()
    }
    close(data)
  }

  @Suppress("DEPRECATION")
  private fun close(data: Bundle) {
    data.getParcelable<ParcelFileDescriptor>(DrawService.IN)?.close()
    data.getParcelable<ParcelFileDescriptor>(DrawService.OUT)?.close()
  }

  private fun end() {
    clock.removeCallbacks(rest)
    if (bound) context.unbindService(connection)
    bound = false
    remote = null
    unsent.forEach { close(it.data) }
    unsent.clear()
    val left = waiting.values.toList()
    waiting.clear()
    left.forEach { it(null) }
  }
}
