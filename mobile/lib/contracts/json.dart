/// Tolerant access to server JSON. IDs are strings; sequences are ints.
typedef Json = Map<String, dynamic>;

abstract class Model {
  const Model(this.raw);
  final Json raw;

  String str(String key) => raw[key]?.toString() ?? '';
  String? optStr(String key) => raw[key]?.toString();
  int integer(String key) => switch (raw[key]) {
    final num v => v.toInt(),
    final String v => int.tryParse(v) ?? 0,
    _ => 0,
  };
  bool flag(String key) => raw[key] == true || raw[key] == 1;
  Json map(String key) => asJson(raw[key]);
  List<Json> list(String key) => asJsonList(raw[key]);
  DateTime? time(String key) {
    final value = integer(key);
    return value <= 0
        ? null
        : DateTime.fromMillisecondsSinceEpoch(value, isUtc: true);
  }
}

Json asJson(Object? value) =>
    value is Map ? value.cast<String, dynamic>() : <String, dynamic>{};
List<Json> asJsonList(Object? value) => value is List
    ? [
        for (final v in value)
          if (v is Map) v.cast<String, dynamic>(),
      ]
    : const [];

class Page<T> {
  const Page({required this.items, required this.total, required this.page});
  final List<T> items;
  final int total;
  final int page;
}
