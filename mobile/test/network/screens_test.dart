import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/features/auth/login_screen.dart';
import 'package:mobile_client/features/servers/add_server_screen.dart';
import 'package:mobile_client/features/servers/server_list_screen.dart';

class Servers extends Fake implements ServerRepository {
  int attempts = 0;
  bool allowed = false;
  @override
  Future<ServerProfile> probe(String input, {bool allowHttp = false}) async {
    attempts++;
    allowed = allowHttp;
    throw const ApiException(ApiErrorKind.network);
  }

  @override
  Stream<List<ServerProfile>> watch() => Stream.value([]);
}

void main() {
  testWidgets(
    'HTTP requires explicit consent before probing and changing address resets consent',
    (tester) async {
      final repo = Servers();
      await tester.pumpWidget(
        ProviderScope(
          overrides: [serverRepositoryProvider.overrideWithValue(repo)],
          child: const MaterialApp(home: AddServerScreen()),
        ),
      );
      await tester.enterText(find.byType(TextField), 'http://localhost');
      await tester.pump();
      expect(
        tester.widget<FilledButton>(find.byType(FilledButton)).onPressed,
        isNull,
      );
      expect(repo.attempts, 0);
      await tester.tap(find.byType(Checkbox));
      await tester.pump();
      await tester.tap(find.byType(FilledButton));
      await tester.pumpAndSettle();
      expect(repo.allowed, isTrue);
      expect(repo.attempts, 1);
      await tester.enterText(find.byType(TextField), 'http://another');
      await tester.pump();
      expect(tester.widget<Checkbox>(find.byType(Checkbox)).value, isFalse);
    },
  );
  testWidgets(
    'empty list exposes add, login has password masking and disabled submission',
    (tester) async {
      await tester.pumpWidget(
        ProviderScope(
          overrides: [serverRepositoryProvider.overrideWithValue(Servers())],
          child: const MaterialApp(home: ServerListScreen()),
        ),
      );
      await tester.pumpAndSettle();
      // In the bar and as the clear next step on an empty list.
      expect(find.byIcon(Icons.add), findsNWidgets(2));
      expect(find.byType(FilledButton), findsOneWidget);
      await tester.pumpWidget(
        ProviderScope(
          key: UniqueKey(),
          child: const MaterialApp(home: LoginScreen(serverId: 'one')),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        tester.widget<TextField>(find.byType(TextField).last).obscureText,
        isTrue,
      );
      expect(
        tester.widget<FilledButton>(find.byType(FilledButton)).onPressed,
        isNull,
      );
    },
  );
}
