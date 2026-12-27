import 'json.dart';

/// Encrypted, per-scope storage. [scope] is `ServerScope.key`.
abstract interface class LocalStore {
  Future<Json?> readDocument(String scope, String collection, String id);
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Json value,
  );
  Future<void> deleteDocument(String scope, String collection, String id);
  Future<List<Json>> documents(String scope, String collection);

  /// Atomically stores new events (duplicates ignored) and the cursor.
  Future<void> appendEvents(
    String scope,
    String conversationId,
    List<Json> events,
    int cursor,
  );
  Future<List<Json>> events(String scope, String conversationId);
  Future<int> cursor(String scope, String conversationId);
  Future<void> clearScope(String scopePrefix);
  Future<void> trim({required int maxBytesPerServer});
}

abstract interface class SecretStore {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
  Future<void> delete(String key);
}
