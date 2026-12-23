import 'dart:async';
import 'package:flutter/foundation.dart';

/// The directory lists enrolled devices, not online devices. Never infer
/// presence from a grant, a failed query, or lack of a matching response.
class DeskPresence extends ValueNotifier<Map<String, bool>> {
  DeskPresence(this.query) : super(const {});
  final Future<void> Function(List<String>) query;
  Set<String> _ids = {};
  Timer? _next, _deadline;
  String? _account;
  int _generation = 0;
  bool _paused = false;

  void follow(String? account, Iterable<Map<String, dynamic>>? devices) {
    final ids = <String>{
      if (account != null)
        for (final device in devices ?? const <Map<String, dynamic>>[])
          if (device['remote_id'] is String &&
              (device['remote_id'] as String).trim().isNotEmpty &&
              !(device['remote_id'] as String).contains(','))
            (device['remote_id'] as String).trim(),
    };
    if (account == _account && setEquals(ids, _ids)) return;
    _account = account;
    _ids = ids;
    _reset();
    refresh();
  }

  void pause(bool paused) {
    if (_paused == paused) return;
    _paused = paused;
    _reset();
    refresh();
  }

  void _reset() {
    _generation++;
    _next?.cancel();
    _deadline?.cancel();
    if (value.isNotEmpty) value = const {};
  }

  void refresh() {
    if (_paused || _ids.isEmpty || (_deadline?.isActive ?? false)) return;
    final generation = ++_generation;
    _next?.cancel();
    _next = Timer(const Duration(seconds: 15), refresh);
    _deadline = Timer(const Duration(seconds: 10), () {
      if (value.isNotEmpty) value = const {};
    });
    unawaited(Future.sync(() => query(_ids.toList(growable: false)))
        .catchError((Object error) {
      if (generation != _generation || !(_deadline?.isActive ?? false)) return;
      _deadline?.cancel();
      if (value.isNotEmpty) value = const {};
    }));
  }

  void receive(Map<String, dynamic> event) {
    if (!(_deadline?.isActive ?? false)) return;
    final yes = event['onlines'], no = event['offlines'];
    if (yes is! String || no is! String) return;
    final online = yes.split(',').where((v) => v.isNotEmpty).toSet();
    final offline = no.split(',').where((v) => v.isNotEmpty).toSet();
    // The native event bus also carries Recent and Favorites batches.
    if (!setEquals(online.union(offline), _ids) ||
        online.intersection(offline).isNotEmpty) return;
    _deadline?.cancel();
    final next = {for (final id in _ids) id: online.contains(id)};
    if (!mapEquals(value, next)) value = Map.unmodifiable(next);
  }

  @override
  void dispose() {
    _generation++;
    _next?.cancel();
    _deadline?.cancel();
    super.dispose();
  }
}
