import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/app/chat.dart';

void main() {
  test('offers enabled agents and online hosts from real list answers', () {
    final agents = chatAgents(
      {
        'items': [
          {'id': '1', 'name': 'Helper', 'state': 'enabled'},
          {'id': '2', 'name': 'Off', 'state': 'disabled'},
        ],
      },
      {
        'items': [
          {'id': '5', 'name': 'Up', 'state': 'online', 'port': 0},
          {'id': '6', 'name': 'Down', 'state': 'offline', 'port': 0},
        ],
      },
    );
    expect(agents.keys, ['1']);
    expect(agents['1']!.name, 'Helper');
    expect(agents['1']!.hosts, {'5': 'Up'});
  });

  test('without host access an agent is still offered', () {
    final agents = chatAgents({
      'items': [
        {'id': '1', 'name': 'Helper', 'state': 'enabled'},
      ],
    }, const {});
    expect(agents['1']!.hosts, isEmpty);
  });
}
