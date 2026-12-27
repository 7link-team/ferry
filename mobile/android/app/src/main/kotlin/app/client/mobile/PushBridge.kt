package app.client.mobile

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.util.TimeZone

class PushService : FirebaseMessagingService() {
    companion object {
        var rotation: ((String) -> Unit)? = null
    }

    override fun onNewToken(token: String) {
        Handler(Looper.getMainLooper()).post { rotation?.invoke(token) }
    }
}

internal class PushBridge(private val activity: Activity, messenger: BinaryMessenger) {
    private val bridge = MethodChannel(messenger, "app.client/push")
    private val queued = mutableListOf<Map<String, String>>()
    private var ready = false
    private var pending: MethodChannel.Result? = null
    private var options: FirebaseOptions? = null
    private val permissionCode = 31740
    private val randomId = Regex("[a-f0-9]{32}")

    init {
        bridge.setMethodCallHandler(::handle)
    }

    fun tap(intent: Intent?) {
        if (intent?.getStringExtra("v") != "1") return
        val b = intent.getStringExtra("b") ?: return
        val e = intent.getStringExtra("e") ?: return
        if (!randomId.matches(b) || !randomId.matches(e)) return
        val packet = mapOf("v" to "1", "b" to b, "e" to e)
        if (ready) bridge.invokeMethod("tap", packet) else queued.add(packet)
    }

    private fun granted() =
        activity.getSystemService(NotificationManager::class.java).areNotificationsEnabled()

    private fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "ready" -> {
                ready = true
                queued.forEach { bridge.invokeMethod("tap", it) }
                queued.clear()
                result.success(null)
            }
            "available" -> result.success(
                GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(activity) ==
                    ConnectionResult.SUCCESS
            )
            "permission" -> result.success(granted())
            "zone" -> result.success(TimeZone.getDefault().id)
            "validZone" -> result.success(TimeZone.getAvailableIDs().any { it == call.arguments })
            "start" -> {
                if (pending != null) return result.error("busy", null, null)
                pending = result
                try {
                    options = FirebaseOptions.Builder()
                        .setApplicationId(requireNotNull(call.argument<String>("appId")))
                        .setApiKey(requireNotNull(call.argument<String>("apiKey")))
                        .setProjectId(requireNotNull(call.argument<String>("projectId")))
                        .setGcmSenderId(requireNotNull(call.argument<String>("messagingSenderId")))
                        .build()
                    if (Build.VERSION.SDK_INT >= 33 && !granted() &&
                        call.argument<Boolean>("request") == true
                    ) {
                        activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), permissionCode)
                    } else register()
                } catch (_: Exception) {
                    fail()
                }
            }
            "stop" -> {
                stop()
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    fun permissionResult(code: Int): Boolean {
        if (code != permissionCode) return false
        register()
        return true
    }

    private fun register() {
        val reply = pending ?: return
        if (!granted()) {
            pending = null
            reply.success(null)
            return
        }
        try {
            val configured = requireNotNull(options)
            val app = FirebaseApp.getApps(activity).firstOrNull { it.name == FirebaseApp.DEFAULT_APP_NAME }
                ?: FirebaseApp.initializeApp(activity.applicationContext, configured)
            if (app.options != configured) return fail()
            FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
                if (pending !== reply) return@addOnCompleteListener
                if (!task.isSuccessful) return@addOnCompleteListener fail()
                pending = null
                PushService.rotation = { bridge.invokeMethod("token", it) }
                reply.success(task.result)
            }
        } catch (_: Exception) {
            fail()
        }
    }

    private fun fail() {
        pending?.error("unavailable", null, null)
        pending = null
    }

    private fun stop() {
        PushService.rotation = null
        options = null
        pending?.success(null)
        pending = null
    }

    fun dispose() {
        stop()
        bridge.setMethodCallHandler(null)
    }
}
