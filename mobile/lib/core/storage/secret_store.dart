import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import '../../contracts/storage.dart';

class SecureSecretStore implements SecretStore {
  const SecureSecretStore([this.storage = const FlutterSecureStorage()]);
  final FlutterSecureStorage storage;
  @override
  Future<String?> read(String key) => storage.read(key: 'client.$key');
  @override
  Future<void> write(String key, String value) =>
      storage.write(key: 'client.$key', value: value);
  @override
  Future<void> delete(String key) => storage.delete(key: 'client.$key');
}
