import 'dart:async';

// Only presentation state crosses the bridge. The native worker owns all keys.
typedef DeskCall = Future<Map<String, dynamic>> Function(String command);

class DeskSession {
  DeskSession(this.call, this.open, this.changed);
  final DeskCall call;
  final Future<bool> Function(Uri) open;
  final void Function() changed;
  bool renewable = false;
  bool busy = false, initialized = false, incoming = false, truncated = false;
  String? account, pendingKey, error;
  List<Map<String, dynamic>>? devices;
  int _epoch = 0;
  Timer? _expiry;
  final _elapsed = Stopwatch()..start();
  int? _deadline, _controlUntil;
  bool get controlExpired => _controlUntil != null &&
      _elapsed.elapsedMilliseconds >= _controlUntil!;

  String loginMethodFor(String id) => devices?.any((device) =>
      device['remote_id'] == id && device['current'] != true &&
      device['incoming'] == true) == true ? 'poolai-account' : '';

  // A peer may have finished enrollment since the last directory refresh.
  // Recheck a negative entry, never infer permission from device membership.
  Future<String?> resolveLoginMethod(String id) async {
    if (account == null || expireIfDue()) return null;
    final method = loginMethodFor(id);
    if (method.isNotEmpty) return method;
    if (devices != null &&
        !devices!.any((d) => d['remote_id'] == id && d['current'] != true)) {
      return '';
    }
    final refresh = busy ? _sync : run('current');
    if (refresh == null) return null;
    final epoch = _epoch;
    await refresh;
    if (epoch != _epoch || account == null || expireIfDue()) return null;
    return loginMethodFor(id);
  }

  void _clear() {
    _expiry?.cancel();
    _deadline = _controlUntil = null;
    initialized = true;
    account = pendingKey = null;
    devices = null;
    renewable = incoming = truncated = false;
  }

  bool expireIfDue() {
    final deadline = _deadline;
    if (deadline == null || _elapsed.elapsedMilliseconds < deadline)
      return false;
    ++_epoch;
    _clear();
    busy = false;
    error = '登录已过期，请重新登录';
    changed();
    return true;
  }

  Future<void> cancel() async {
    if (pendingKey == null) return;
    ++_epoch;
    pendingKey = null;
    changed();
    try {
      await call('cancel');
    } catch (_) {
      error = '取消授权失败，请重试';
    }
    busy = false;
    changed();
  }

  Future<void>? _sync;
  Future<void> run(String action) {
    if (busy) return Future.value();
    final work = _run(action);
    _sync = action == 'current' || action == 'begin' ? work : null;
    return work;
  }

  Future<void> _run(String action) async {
    final epoch = ++_epoch;
    busy = true;
    error = null;
    if (action == 'disable-incoming') incoming = false;
    changed();
    try {
      var reply = await call(action);
      if (epoch != _epoch) return;
      if (reply['state'] == 'approval') {
        final info = reply['approval'] as Map;
        final url = Uri.parse(info['authorization_url'] as String);
        if (url.scheme != 'https' ||
            url.host != 'poolai.chat' ||
            url.userInfo.isNotEmpty ||
            url.port != 443 ||
            url.path != '/desk/authorize' ||
            url.hasFragment ||
            url.queryParametersAll.length != 1 ||
            url.queryParametersAll['request']?.length != 1 ||
            !RegExp(r'^[a-zA-Z0-9_-]{43}$')
                .hasMatch(url.queryParameters['request'] ?? '')) {
          throw const FormatException();
        }
        pendingKey = info['public_key'] as String;
        changed();
        if (!await open(url)) throw const FormatException();
        for (var i = 0; i < 80; i++) {
          await Future<void>.delayed(const Duration(seconds: 2));
          if (epoch != _epoch) return;
          reply = await call('poll');
          if (reply['state'] != 'pending') break;
        }
      }
      if (epoch != _epoch) return;
      switch (reply['state']) {
        case 'signed_in':
          final status = reply['status'] as Map;
          final name = status['account_name'] as String;
          if (name.trim().isEmpty) throw const FormatException();
          final expires = status['expires'];
          if (expires is! int ||
              status['logged_in'] != true ||
              expires <= 0 ||
              expires > 9000000000000) {
            _clear();
            throw const FormatException();
          }
          // Older native hosts omit server_time. Convert absolute timestamps
          // once so subsequent wall-clock changes cannot sign the UI out.
          final serverTime = status['server_time'];
          final reference = serverTime is int && serverTime > 0
              ? serverTime * 1000
              : DateTime.now().millisecondsSinceEpoch;
          final offset = _elapsed.elapsedMilliseconds - reference;
          _deadline = expires * 1000 + offset;
          if (expireIfDue()) return;
          _expiry?.cancel();
          _expiry = Timer(
              Duration(
                  milliseconds:
                      _deadline! - _elapsed.elapsedMilliseconds),
              expireIfDue);
          // Keep the current directory during periodic refresh so a click in
          // Recent/Favorites cannot fall back to a password mid-refresh.
          if (action != 'current' || account != name) devices = null;
          account = name;
          initialized = true;
          final until = status['control_until'];
          _controlUntil = until is int && until <= expires ? until * 1000 + offset : null;
          incoming = status['incoming'] == true && !controlExpired;
          renewable = incoming && status['renewable'] == true;
          pendingKey = null;
          changed();
          try {
            final page = await call('devices');
            if (epoch != _epoch || expireIfDue()) return;
            if (page['state'] == 'signed_out' ||
                page['reason'] == 'expired' ||
                page['reason'] == 'denied') {
              _clear();
              return;
            }
            final data = page['directory'] as Map;
            devices = (data['devices'] as List).cast<Map<String, dynamic>>().map((d) =>
                d['current'] == true ? {...d, 'incoming': incoming} : d).toList();
            truncated = data['truncated'] == true;
          } catch (_) {
            if (epoch == _epoch) {
              devices = null;
              error = '设备列表暂时不可用，请刷新重试';
            }
          }
          break;
        case 'signed_out':
          _clear();
          break;
        default:
          if (action == 'current' &&
              (reply['reason'] == 'expired' || reply['reason'] == 'denied'))
            _clear();
          error = reply['reason'] == 'denied'
              ? '授权未通过，请重新确认'
              : reply['reason'] == 'expired' || reply['state'] == 'pending'
                  ? '授权已过期，请重试'
                  : '暂时无法连接账号服务，请重试';
      }
    } catch (_) {
      if (epoch == _epoch) error = '账号验证失败，请检查网络和浏览器后重试';
    } finally {
      if (epoch == _epoch) {
        if (pendingKey != null) {
          pendingKey = null;
          try {
            await call('cancel');
          } catch (_) {
            error = '授权未完成，请刷新重试';
          }
        }
        busy = false;
        changed();
      }
    }
  }
}

// The website keeps the preview suffix in version, GitHub uses it only in
// the tag. Compare numeric versions but retain the original tag for downloads.
String? deskReleaseVersion(Map release) {
  final raw = release['version'];
  if (raw is! String) return null;
  final match = RegExp(
    r'^(\d{1,8}\.\d{1,8}\.\d{1,8})(-preview\.(?:[a-z]+\.)?\d{1,16})?$',
  ).firstMatch(raw);
  if (match == null) return null;
  if (match[2] != null && release['channel'] != 'preview') return null;
  return match[1];
}

// A catalog is a discovery source, never an instruction to execute a binary.
String? newestDeskVersion(Map build, Map catalog) {
  if (catalog['schema_version'] != 1) throw const FormatException();
  List<int> parse(String v) {
    if (!RegExp(r'^\d{1,8}\.\d{1,8}\.\d{1,8}$').hasMatch(v)) {
      throw const FormatException();
    }
    return v.split('.').map(int.parse).toList();
  }

  String best = build['version'];
  var parts = parse(best);
  for (final r in catalog['releases'] as List) {
    if (r['channel'] != 'stable' &&
        !(build['channel'] == 'preview' && r['channel'] == 'preview')) continue;
    if (!(r['artifacts'] as List).any((a) =>
        a['platform'] == build['platform'] &&
        (a['arch'] == build['arch'] ||
            (a['platform'] == 'android' && a['arch'] == 'universal') ||
            (a['platform'] == 'ios' && a['distribution'] == 'app-store')))) {
      continue;
    }
    final version = deskReleaseVersion(r);
    if (version == null) continue;
    final next = parse(version);
    for (var i = 0; i < 3; i++) {
      if (next[i] == parts[i]) continue;
      if (next[i] > parts[i]) {
        best = version;
        parts = next;
      }
      break;
    }
  }
  return best == build['version'] ? null : best;
}
