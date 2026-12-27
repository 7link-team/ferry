package app.client.mobile

import android.os.Bundle
import android.content.Intent
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.embedding.android.FlutterFragmentActivity

class MainActivity : FlutterFragmentActivity() {
    private var push: PushBridge? = null

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        push = PushBridge(this, flutterEngine.dartExecutor.binaryMessenger).also { it.tap(intent) }
    }

    override fun cleanUpFlutterEngine(flutterEngine: FlutterEngine) {
        push?.dispose()
        push = null
        super.cleanUpFlutterEngine(flutterEngine)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        push?.tap(intent)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int, permissions: Array<out String>, grantResults: IntArray
    ) {
        if (push?.permissionResult(requestCode) != true) {
            super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Android tints the focused view after a key press; here that is the whole
        // screen. The Flutter view appears later, so every newly focused view is set.
        window.decorView.viewTreeObserver.addOnGlobalFocusChangeListener { _, focused ->
            focused?.defaultFocusHighlightEnabled = false
        }
    }
}
