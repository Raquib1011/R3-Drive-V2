package com.raquib.r3drive

import android.Manifest
import android.animation.ValueAnimator
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.LayerDrawable
import android.graphics.drawable.StateListDrawable
import android.os.Build
import android.os.Bundle
import android.util.Size
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.animation.LinearInterpolator
import android.widget.Button
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.min

/**
 * Full-screen camera that reads the QR code on a sharing PC's Share page.
 *
 * Everything happens on the phone: CameraX shows the picture and ZXing reads
 * the code; nothing is sent anywhere. Only R3-Drive codes ("r3://...") are
 * returned. Not exported: only this app can open it (from R3Plugin.scanQr).
 */
class ScanActivity : ComponentActivity() {

  companion object {
    // The app's colours (crates/r3-ui/style.css).
    private val CORAL = Color.rgb(0xFF, 0x6B, 0x4A)
    private val CORAL_EDGE = Color.rgb(0x9E, 0x3A, 0x24)
    private val ON_COLOR = Color.rgb(0x24, 0x22, 0x1F)
    private val INK = Color.rgb(0xF4, 0xEF, 0xE6)

    const val EXTRA_TEXT = "text"
    const val EXTRA_ERROR = "error"
    /** The camera permission was refused and Android won't ask again. */
    const val RESULT_CAMERA_BLOCKED = RESULT_FIRST_USER
    /** The camera couldn't be used (busy, missing, broken). */
    const val RESULT_CAMERA_ERROR = RESULT_FIRST_USER + 1
    /** R3-Drive codes are short; anything longer is not one. */
    private const val MAX_TEXT = 1024
  }

  private lateinit var preview: PreviewView
  private lateinit var tip: TextView
  private val analysisThread: ExecutorService = Executors.newSingleThreadExecutor()
  private val done = AtomicBoolean(false)
  private val reader = MultiFormatReader().apply {
    setHints(
      mapOf(
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
        DecodeHintType.TRY_HARDER to true,
        DecodeHintType.ALSO_INVERTED to true,
      )
    )
  }

  private val askCamera =
    registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
      if (granted) {
        startCamera()
      } else if (!shouldShowRequestPermissionRationale(Manifest.permission.CAMERA)) {
        // "Don't ask again" (or refused twice): only Settings can change it now.
        setResult(RESULT_CAMERA_BLOCKED)
        finish()
      } else {
        setResult(RESULT_CANCELED)
        finish()
      }
    }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    setContentView(buildLayout())
    if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
      startCamera()
    } else {
      askCamera.launch(Manifest.permission.CAMERA)
    }
  }

  override fun onDestroy() {
    super.onDestroy()
    analysisThread.shutdown()
  }

  private fun dp(v: Int): Int =
    TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), resources.displayMetrics).toInt()

  /**
   * The app's coral key (style.css --coral on its --coral-edge): a face on a
   * darker edge, pressed down onto the edge while touched.
   */
  private fun coralKey(): StateListDrawable {
    fun shape(color: Int) = GradientDrawable().apply {
      cornerRadius = dp(16).toFloat()
      setColor(color)
    }
    fun key(faceTop: Int, faceBottom: Int) = LayerDrawable(arrayOf(shape(CORAL_EDGE), shape(CORAL))).apply {
      setLayerInset(0, 0, faceTop, 0, 0)
      setLayerInset(1, 0, faceTop, 0, faceBottom)
    }
    return StateListDrawable().apply {
      addState(intArrayOf(android.R.attr.state_pressed), key(dp(4), dp(1)))
      addState(intArrayOf(), key(0, dp(5)))
    }
  }

  private fun buildLayout(): View {
    val root = FrameLayout(this)
    root.setBackgroundColor(Color.BLACK)

    preview = PreviewView(this).apply {
      scaleType = PreviewView.ScaleType.FILL_CENTER
      // TextureView-based preview: plays well with the overlay drawn on top.
      implementationMode = PreviewView.ImplementationMode.COMPATIBLE
    }
    root.addView(preview, FrameLayout.LayoutParams(-1, -1))
    root.addView(FrameOverlay(this), FrameLayout.LayoutParams(-1, -1))

    tip = TextView(this).apply {
      text = "Point the camera at the QR code on the sharing PC"
      setTextColor(INK)
      textSize = 17f
      typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
      gravity = Gravity.CENTER
      setPadding(dp(24), dp(16), dp(24), dp(16))
    }
    root.addView(tip, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))

    val cancel = Button(this).apply {
      text = "Cancel"
      isAllCaps = false
      textSize = 17f
      typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
      setTextColor(ON_COLOR)
      background = coralKey()
      stateListAnimator = null // no Material shadow: the key has its own edge
      minWidth = dp(200)
      minHeight = dp(60)
      setPadding(dp(32), dp(10), dp(32), dp(14))
      setOnClickListener {
        setResult(RESULT_CANCELED)
        finish()
      }
    }
    root.addView(
      cancel,
      FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply { bottomMargin = dp(32) }
    )

    // The app draws behind the status and navigation bars: keep the text
    // and the button clear of them.
    ViewCompat.setOnApplyWindowInsetsListener(root) { _, insets ->
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
      tip.setPadding(dp(24), bars.top + dp(16), dp(24), dp(16))
      (cancel.layoutParams as FrameLayout.LayoutParams).bottomMargin = bars.bottom + dp(32)
      cancel.requestLayout()
      insets
    }
    return root
  }

  private fun startCamera() {
    val future = ProcessCameraProvider.getInstance(this)
    future.addListener({
      if (isFinishing || isDestroyed) return@addListener
      try {
        val provider = future.get()
        val camera = when {
          provider.hasCamera(CameraSelector.DEFAULT_BACK_CAMERA) -> CameraSelector.DEFAULT_BACK_CAMERA
          provider.hasCamera(CameraSelector.DEFAULT_FRONT_CAMERA) -> CameraSelector.DEFAULT_FRONT_CAMERA
          else -> return@addListener fail("This device has no camera.")
        }
        val show = Preview.Builder().build()
        show.setSurfaceProvider(preview.surfaceProvider)
        val analysis = ImageAnalysis.Builder()
          .setResolutionSelector(
            ResolutionSelector.Builder()
              .setResolutionStrategy(
                ResolutionStrategy(Size(1280, 720), ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER)
              )
              .build()
          )
          .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
          .build()
        analysis.setAnalyzer(analysisThread) { image -> analyze(image) }
        provider.unbindAll()
        provider.bindToLifecycle(this, camera, show, analysis)
      } catch (e: Exception) {
        fail("The camera couldn't start. Close other camera apps and try again.")
      }
    }, ContextCompat.getMainExecutor(this))
  }

  private fun fail(message: String) {
    if (!done.compareAndSet(false, true)) return
    setResult(RESULT_CAMERA_ERROR, Intent().putExtra(EXTRA_ERROR, message))
    finish()
  }

  /** Runs on the analysis thread for each camera frame (the newest only). */
  private fun analyze(image: ImageProxy) {
    try {
      if (done.get()) return
      // Plane 0 of YUV_420_888 is the brightness picture, all ZXing needs.
      val plane = image.planes[0]
      val buffer = plane.buffer
      val bytes = ByteArray(buffer.remaining())
      buffer.get(bytes)
      val width = image.width
      val height = image.height
      val stride = plane.rowStride
      if (stride < width || bytes.size < stride * (height - 1) + width) return
      // Only the middle of the picture, where the frame is drawn: faster, and
      // it avoids reading some other code at the edge of the screen.
      val side = (min(width, height) * 0.85).toInt()
      val source = PlanarYUVLuminanceSource(
        bytes, stride, height, (width - side) / 2, (height - side) / 2, side, side, false
      )
      val text = reader.decodeWithState(BinaryBitmap(HybridBinarizer(source))).text ?: return
      if (text.startsWith("r3://", ignoreCase = true) && text.length <= MAX_TEXT) {
        if (done.compareAndSet(false, true)) {
          runOnUiThread {
            preview.performHapticFeedback(
              if (Build.VERSION.SDK_INT >= 30) HapticFeedbackConstants.CONFIRM else HapticFeedbackConstants.VIRTUAL_KEY
            )
            setResult(RESULT_OK, Intent().putExtra(EXTRA_TEXT, text))
            finish()
          }
        }
      } else {
        runOnUiThread { tip.text = "That's a different QR code. Use the one on R3-Drive's Share page." }
      }
    } catch (e: Exception) {
      // No code in this frame (ZXing's NotFoundException and friends): try the next.
    } finally {
      reader.reset()
      image.close()
    }
  }

  /**
   * Dims the camera picture except for a square in the middle, marks the
   * square's corners with coral brackets, and sweeps a thin coral line down
   * it. The line stays still when Android's animations are turned off
   * (Settings › Accessibility › Remove animations).
   */
  private class FrameOverlay(context: Context) : View(context) {
    private val density = context.resources.displayMetrics.density
    private val dim = Paint().apply { color = Color.argb(170, 0x24, 0x22, 0x1F) }
    private val bracket = Paint(Paint.ANTI_ALIAS_FLAG).apply {
      color = CORAL
      style = Paint.Style.STROKE
      strokeWidth = 6f * density
      strokeCap = Paint.Cap.ROUND
      strokeJoin = Paint.Join.ROUND
    }
    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply {
      color = CORAL
      strokeWidth = 2.5f * density
      strokeCap = Paint.Cap.ROUND
    }
    private val hole = Path()
    private val corners = Path()
    private val box = RectF()
    /** Where the line is: 0 at the top of the square, 1 at the bottom. */
    private var sweep = 0.5f
    private val animator: ValueAnimator? =
      if (ValueAnimator.areAnimatorsEnabled()) {
        ValueAnimator.ofFloat(0.06f, 0.94f).apply {
          duration = 2200
          repeatCount = ValueAnimator.INFINITE
          repeatMode = ValueAnimator.REVERSE
          interpolator = LinearInterpolator()
          addUpdateListener {
            sweep = it.animatedValue as Float
            invalidate()
          }
        }
      } else {
        null
      }

    override fun onAttachedToWindow() {
      super.onAttachedToWindow()
      animator?.start()
    }

    override fun onDetachedFromWindow() {
      animator?.cancel()
      super.onDetachedFromWindow()
    }

    override fun onDraw(canvas: Canvas) {
      val side = min(width, height) * 0.7f
      val left = (width - side) / 2f
      val top = (height - side) / 2f
      box.set(left, top, left + side, top + side)
      val r = 20f * density
      hole.reset()
      hole.fillType = Path.FillType.EVEN_ODD
      hole.addRect(0f, 0f, width.toFloat(), height.toFloat(), Path.Direction.CW)
      hole.addRoundRect(box, r, r, Path.Direction.CW)
      canvas.drawPath(hole, dim)

      // Four L-shaped brackets on the corners of the square.
      val arm = 34f * density
      corners.reset()
      corners.moveTo(box.left, box.top + arm); corners.lineTo(box.left, box.top); corners.lineTo(box.left + arm, box.top)
      corners.moveTo(box.right - arm, box.top); corners.lineTo(box.right, box.top); corners.lineTo(box.right, box.top + arm)
      corners.moveTo(box.right, box.bottom - arm); corners.lineTo(box.right, box.bottom); corners.lineTo(box.right - arm, box.bottom)
      corners.moveTo(box.left + arm, box.bottom); corners.lineTo(box.left, box.bottom); corners.lineTo(box.left, box.bottom - arm)
      canvas.drawPath(corners, bracket)

      val inset = 18f * density
      val y = box.top + side * sweep
      canvas.drawLine(box.left + inset, y, box.right - inset, y, line)
    }
  }
}
