package app.hearth

import android.Manifest.permission.CAMERA
import android.content.pm.PackageManager.PERMISSION_GRANTED
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.lifecycle.awaitInstance
import androidx.camera.view.PreviewView
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat.checkSelfPermission
import androidx.core.content.ContextCompat.getMainExecutor
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.LuminanceSource
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import java.util.concurrent.Executors
import kotlinx.coroutines.awaitCancellation

private const val PREFIX = "hearth://device/"

/** Looks for the code of a device with the camera; other codes are let by. */
@Composable
fun Scanner(onCode: (String) -> Unit, onClose: () -> Unit) {
    val context = LocalContext.current
    var allowed by remember { mutableStateOf(checkSelfPermission(context, CAMERA) == PERMISSION_GRANTED) }
    var refused by remember { mutableStateOf(false) }
    val ask = rememberLauncherForActivityResult(RequestPermission()) {
        allowed = it
        refused = !it
    }
    LaunchedEffect(Unit) { if (!allowed) ask.launch(CAMERA) }
    BackHandler(onBack = onClose)
    Box(Modifier.fillMaxSize().background(Color.Black)) {
        if (allowed) Camera(onCode)
        Text(
            when {
                refused -> "Hearth needs the camera to read the code. You can allow it in the " +
                    "phone's settings, or paste the link instead."
                else -> "Point the camera at the code on your computer."
            },
            Modifier.align(if (refused) Alignment.Center else Alignment.BottomCenter).padding(32.dp),
            color = Color.White,
            textAlign = TextAlign.Center,
        )
        IconButton(onClose, Modifier.padding(8.dp)) {
            Icon(painterResource(R.drawable.close), "Close", tint = Color.White)
        }
    }
}

@Composable
private fun Camera(onCode: (String) -> Unit) {
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val view = remember { PreviewView(context) }
    val found by rememberUpdatedState(onCode)
    LaunchedEffect(owner) {
        val worker = Executors.newSingleThreadExecutor()
        val main = getMainExecutor(context)
        var done = false
        val preview = Preview.Builder().build().apply { surfaceProvider = view.surfaceProvider }
        val analysis = ImageAnalysis.Builder().build()
        analysis.setAnalyzer(worker) { image ->
            val code = image.use(::readCode)
            if (code != null) {
                main.execute {
                    if (!done) found(code)
                    done = true
                }
            }
        }
        val cameras = ProcessCameraProvider.awaitInstance(context)
        try {
            cameras.bindToLifecycle(owner, CameraSelector.DEFAULT_BACK_CAMERA, preview, analysis)
            awaitCancellation()
        } finally {
            cameras.unbindAll()
            worker.shutdown()
        }
    }
    AndroidView({ view }, Modifier.fillMaxSize())
}

private fun readCode(image: ImageProxy): String? {
    // the first plane is the brightness, all that a QR code needs
    val plane = image.planes[0]
    val bytes = ByteArray(plane.buffer.remaining()).also(plane.buffer::get)
    // the last row may stop short of the stride
    val rows = minOf(image.height, bytes.size / plane.rowStride)
    return readCode(
        PlanarYUVLuminanceSource(bytes, plane.rowStride, rows, 0, 0, image.width, rows, false)
    )
}

fun readCode(picture: LuminanceSource): String? =
    try {
        val hints = mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE))
        val text = MultiFormatReader().decode(BinaryBitmap(HybridBinarizer(picture)), hints).text
        text.takeIf { it.startsWith(PREFIX) }
    } catch (_: ReaderException) {
        null
    }
