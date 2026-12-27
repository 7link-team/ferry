# Mobile app

The Flutter client for Android and iOS. It talks to a server chosen by the user; one app can hold several servers.

Requires Flutter 3.44.2 (Dart 3.12.2). Run every command from this directory.

## Develop and check

```sh
flutter pub get
flutter run
```

```sh
dart run tool/brand/check.dart
dart run tool/generate/l10n.dart --check
dart run tool/generate/theme.dart --check
flutter analyze --no-fatal-infos
flutter test
```

Texts and theme colours are generated from the web client. After changing them there, run the two generators without `--check`.

| Directory | Content |
| --- | --- |
| `lib/app` | Start-up, session, navigation |
| `lib/core` | Design, texts, network, encrypted storage |
| `lib/contracts` | Interfaces between the parts |
| `lib/features` | One directory per feature |
| `lib/rendering` | Markdown, code, diffs, diagrams |

## Brand

Name, application id, link scheme, icon and splash image live only in `brand/`. After changing them run `npm ci` in the repository root, then:

```sh
dart run tool/brand/apply.dart
```

Pass a directory to use another brand. `tool/brand/check.dart` fails when a brand value appears elsewhere.

## Push notifications

Push is off unless the build carries the client values of your own push project. Without them the app says that push is not available and everything else works.

| Build value (`--dart-define`) | Platform |
| --- | --- |
| `PUSH_FIREBASE_API_KEY`, `PUSH_FIREBASE_APP_ID`, `PUSH_FIREBASE_PROJECT_ID`, `PUSH_FIREBASE_SENDER_ID` | Android |
| `PUSH_APNS=true` | iOS |

iOS also needs two Xcode build settings: `CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements` and `APS_ENVIRONMENT` (`development` or `production`), and a provisioning profile that allows push.

These are public client values. The sending credentials belong to the server settings and must never be put into the app.

## Release signing (Android)

`flutter build apk --release` reads `MOBILE_ANDROID_KEYSTORE_BASE64`, `MOBILE_ANDROID_STORE_PASSWORD`, `MOBILE_ANDROID_KEY_ALIAS` and `MOBILE_ANDROID_KEY_PASSWORD` from the environment and fails without them.
