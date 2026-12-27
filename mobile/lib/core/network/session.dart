import '../../contracts/json.dart';

class SessionWindow {
  SessionWindow._(this.access, this.refresh, this.before, this.enabled);
  final int access, refresh;
  final double before;
  bool enabled;

  static SessionWindow? observe(Json data, int elapsed) {
    final now = data['server_time_ms'],
        access = data['access_expires_at_ms'],
        refresh = data['refresh_expires_at_ms'],
        ttl = data['access_ttl_ms'];
    if (now is! int || access is! int || refresh is! int) return null;
    return SessionWindow._(
      elapsed + access - now,
      elapsed + refresh - now,
      ttl is int && ttl > 0 ? (ttl / 5).clamp(0, 60000).toDouble() : 60000,
      data['auto_renew'] == true && data['refreshable'] == true,
    );
  }

  bool resumable(int now) => enabled && now < refresh;
  bool due(int now) =>
      resumable(now) && access < refresh && access - now <= before;
}
