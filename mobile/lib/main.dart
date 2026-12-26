import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'app/app.dart';
import 'app/bootstrap.dart';
import 'app/chat.dart';
import 'features/conversations/composer/media.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  // Readable leftovers of an earlier run; a failure must not stop the start.
  await Future.wait([
    clearPreviews(),
    clearPickedCopies(),
  ]).catchError((Object _) => <void>[]);
  await launch(AppServices.start);
}

/// Encrypted storage can fail to open (a lost key, a full disk). Say so and let
/// the user try again instead of showing a blank screen or dropping the data.
Future<void> launch(Future<AppServices> Function() start) async {
  try {
    final services = await start();
    runApp(
      ProviderScope(
        overrides: services.overrides(),
        child: ClientApp(services: services),
      ),
    );
  } catch (_) {
    runApp(StartFailureApp(onRetry: () => launch(start)));
  }
}
