import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/core/design/design.dart';

void main() {
  testWidgets('long press fires at 400 ms without a tap', (tester) async {
    var taps = 0;
    var presses = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ListRow(
            title: 'Item',
            onTap: () => taps++,
            onLongPress: () => presses++,
          ),
        ),
      ),
    );
    final gesture = await tester.startGesture(
      tester.getCenter(find.text('Item')),
    );
    await tester.pump(const Duration(milliseconds: 399));
    expect(presses, 0);
    await tester.pump(const Duration(milliseconds: 1));
    await gesture.up();
    expect(presses, 1);
    expect(taps, 0);
  });

  testWidgets('wide shell caps content and selects tabs by id', (tester) async {
    String? selected;
    const content = Key('content');
    await tester.pumpWidget(
      MaterialApp(
        home: AppScaffold(
          body: const SizedBox.expand(key: content),
          tabs: const [
            AppTab(
              id: 'disabled',
              label: 'Hidden',
              icon: Icons.lock,
              available: true,
              permitted: false,
            ),
            AppTab(
              id: 'visible',
              label: 'Open',
              icon: Icons.home,
              available: true,
              permitted: true,
            ),
          ],
          onTabSelected: (id) => selected = id,
        ),
      ),
    );
    expect(tester.getSize(find.byKey(content)).width, 720);
    expect(find.text('Hidden'), findsNothing);
    await tester.tap(find.text('Open'));
    expect(selected, 'visible');
  });

  testWidgets('swiping reveals an explicit action without invoking it', (
    tester,
  ) async {
    var calls = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SwipeRow(
            action: AppButton(label: 'Archive', onPressed: () => calls++),
            child: const ListRow(title: 'Example'),
          ),
        ),
      ),
    );
    await tester.drag(find.text('Example'), const Offset(-200, 0));
    await tester.pumpAndSettle();
    expect(calls, 0);
    await tester.tap(find.text('Archive'));
    expect(calls, 1);
  });
  testWidgets('loading locks the button and input changes propagate', (
    tester,
  ) async {
    var value = '';
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Column(
            children: [
              TextInput(label: 'Name', onChanged: (v) => value = v),
              AppButton(
                label: 'Save',
                loading: true,
                onPressed: () => value = 'sent',
              ),
            ],
          ),
        ),
      ),
    );
    await tester.enterText(find.byType(TextField), 'edited');
    await tester.tap(find.byType(AppButton));
    expect(value, 'edited');
  });
}
