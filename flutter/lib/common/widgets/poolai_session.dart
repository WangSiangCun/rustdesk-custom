import 'dart:async';

// Only presentation state crosses the bridge. The native worker owns all keys.
typedef DeskCall = Future<Map<String, dynamic>> Function(String command);

class DeskSession {
  DeskSession(this.call, this.open, this.changed);
  final DeskCall call;
  final Future<bool> Function(Uri) open;
  final void Function() changed;
  bool busy = false, initialized = false, incoming = false, truncated = false;
  String? account, pendingKey, error;
  List<Map<String, dynamic>>? devices;
  int _epoch = 0;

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

  Future<void> run(String action) async {
    if (busy) return;
    final epoch = ++_epoch;
    busy = true;
    error = null;
    if (action == 'disable-incoming') incoming = false;
    changed();
    try {
      var reply = await call(action);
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
          account = name;
          initialized = true;
          incoming = status['incoming'] == true;
          pendingKey = null;
          devices = null;
          changed();
          try {
            final data = (await call('devices'))['directory'] as Map;
            devices = (data['devices'] as List).cast<Map<String, dynamic>>();
            truncated = data['truncated'] == true;
          } catch (_) {
            error = '设备列表暂时不可用，请刷新重试';
          }
          break;
        case 'signed_out':
          initialized = true;
          account = null;
          devices = null;
          incoming = truncated = false;
          break;
        default:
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
    if (r['channel'] != 'stable') continue;
    if (!(r['artifacts'] as List).any((a) =>
        a['platform'] == build['platform'] &&
        (a['arch'] == build['arch'] ||
            (a['platform'] == 'android' && a['arch'] == 'universal') ||
            (a['platform'] == 'ios' && a['distribution'] == 'app-store')))) {
      continue;
    }
    final next = parse(r['version']);
    for (var i = 0; i < 3; i++) {
      if (next[i] == parts[i]) continue;
      if (next[i] > parts[i]) {
        best = r['version'];
        parts = next;
      }
      break;
    }
  }
  return best == build['version'] ? null : best;
}
