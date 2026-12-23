import 'dart:async';
import 'dart:ui' show AppLifecycleState;
import 'package:flutter/foundation.dart';

/// The directory lists enrolled devices, not online devices. Never infer
/// presence from a grant, a failed query, or lack of a matching response.
class DeskPresence extends ValueNotifier<Map<String, bool>> {
  DeskPresence(this.query) : super(const {});
  final Future<Map<String, bool>> Function() query;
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
    unawaited(Future.sync(query).then((next) {
      if (generation != _generation || !(_deadline?.isActive ?? false)) return;
      _deadline?.cancel();
      if (!setEquals(next.keys.toSet(), _ids)) {
        if (value.isNotEmpty) value = const {};
        return;
      }
      if (!mapEquals(value, next)) value = Map.unmodifiable(next);
    }).catchError((Object error) {
      if (generation != _generation || !(_deadline?.isActive ?? false)) return;
      _deadline?.cancel();
      if (value.isNotEmpty) value = const {};
    }));
  }

  void lifecycle(AppLifecycleState state, {required bool desktop}) {
    // Desktop inactive means unfocused, not hidden.
    pause(state != AppLifecycleState.resumed &&
        !(desktop && state == AppLifecycleState.inactive));
  }

  @override
  void dispose() {
    _generation++;
    _next?.cancel();
    _deadline?.cancel();
    super.dispose();
  }
}
