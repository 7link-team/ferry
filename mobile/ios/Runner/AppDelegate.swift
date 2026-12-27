import Flutter
import UIKit
import UserNotifications

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  let push = PushBridge()

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    UNUserNotificationCenter.current().delegate = push
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "NativePush") {
      push.connect(registrar.messenger())
    }
  }

  override func application(
    _ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data
  ) {
    push.registered(token)
    super.application(application, didRegisterForRemoteNotificationsWithDeviceToken: token)
  }

  override func application(
    _ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error
  ) {
    push.failed()
    super.application(application, didFailToRegisterForRemoteNotificationsWithError: error)
  }
}

final class PushBridge: NSObject, UNUserNotificationCenterDelegate {
  private var channel: FlutterMethodChannel?
  private var waiting: FlutterResult?
  private var listening = false
  private var ready = false
  private var generation = 0
  private var queue = [[String: String]]()

  func connect(_ messenger: FlutterBinaryMessenger) {
    ready = false
    let bridge = FlutterMethodChannel(name: "app.client/push", binaryMessenger: messenger)
    channel = bridge
    bridge.setMethodCallHandler { [weak self] call, reply in
      guard let self = self else { return reply(nil) }
      let center = UNUserNotificationCenter.current()
      switch call.method {
      case "ready":
        self.ready = true
        self.queue.forEach { self.channel?.invokeMethod("tap", arguments: $0) }
        self.queue.removeAll()
        reply(nil)
      case "zone":
        reply(TimeZone.current.identifier)
      case "validZone":
        reply(TimeZone(identifier: call.arguments as? String ?? "") != nil)
      case "permission":
        center.getNotificationSettings { settings in
          DispatchQueue.main.async { reply(settings.authorizationStatus == .authorized) }
        }
      case "start":
        guard self.waiting == nil else {
          return reply(FlutterError(code: "busy", message: nil, details: nil))
        }
        self.waiting = reply
        self.generation += 1
        let current = self.generation
        let finish: (Bool) -> Void = { allowed in
          DispatchQueue.main.async {
            guard self.generation == current, self.waiting != nil else { return }
            if allowed {
              self.listening = true
              UIApplication.shared.registerForRemoteNotifications()
            } else {
              self.waiting = nil
              reply(nil)
            }
          }
        }
        if (call.arguments as? [String: Any])?["request"] as? Bool == true {
          center.requestAuthorization(options: [.alert, .sound]) { granted, _ in finish(granted) }
        } else {
          center.getNotificationSettings { settings in finish(settings.authorizationStatus == .authorized) }
        }
      case "stop":
        self.generation += 1
        self.listening = false
        self.waiting?(nil)
        self.waiting = nil
        if call.arguments as? Bool == true {
          UIApplication.shared.unregisterForRemoteNotifications()
        }
        reply(nil)
      default:
        reply(FlutterMethodNotImplemented)
      }
    }
  }

  func registered(_ data: Data) {
    guard listening else { return }
    let token = data.map { String(format: "%02x", $0) }.joined()
    if let reply = waiting {
      waiting = nil
      reply(token)
    } else {
      channel?.invokeMethod("token", arguments: token)
    }
  }

  func failed() {
    waiting?(FlutterError(code: "unavailable", message: nil, details: nil))
    waiting = nil
  }

  func tap(_ response: UNNotificationResponse) {
    let info = response.notification.request.content.userInfo
    guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
      info["v"] as? String == "1",
      let b = info["b"] as? String, let e = info["e"] as? String,
      [b, e].allSatisfy({ $0.utf8.count == 32 && $0.range(of: "^[0-9a-f]{32}$", options: .regularExpression) != nil })
    else { return }
    let packet = ["v": "1", "b": b, "e": e]
    if ready { channel?.invokeMethod("tap", arguments: packet) }
    else { queue.append(packet) }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    DispatchQueue.main.async {
      self.tap(response)
      completionHandler()
    }
  }
}
