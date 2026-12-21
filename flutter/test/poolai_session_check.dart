import 'package:flutter_hbb/common/widgets/poolai_session.dart';

Future<void> main() async {
  final responses = <String, Map<String, dynamic>>{
    'current': {'state': 'signed_out'},
    'logout': {'state': 'signed_out'}
  };
  final session = DeskSession((action) async => responses[action]!,
      (_) => throw StateError('no browser expected'), () {});
  await session.run('current');
  assert(session.initialized && session.account == null);
  responses['begin'] = {
    'state': 'approval',
    'approval': {
      'authorization_url': 'https://example.com/desk/authorize',
      'public_key': 'ref'
    }
  };
  await session.run('begin');
  assert(session.error != null && session.pendingKey == null);
  responses['current'] = {
    'state': 'signed_in',
    'status': {
      'account_name': 'test',
      'logged_in': true,
      'expires': DateTime.now().millisecondsSinceEpoch ~/ 1000 + 60,
      'incoming': true
    }
  };
  await session.run('current');
  assert(session.account == 'test' &&
      session.devices == null &&
      session.error != null);
  responses['devices'] = {
    'state': 'directory',
    'directory': {
      'devices': [
        {'name': 'Desk', 'current': true}
      ],
      'truncated': false
    }
  };
  await session.run('current');
  assert(session.error == null && session.devices!.single['name'] == 'Desk');
  responses['devices']!['directory']['devices'] = [
    {'current': true, 'remote_id': '123', 'incoming': true},
    {'current': false, 'remote_id': '456', 'incoming': true},
    {'current': false, 'remote_id': '789', 'incoming': false},
  ];
  await session.run('current');
  assert(session.loginMethodFor('456') == 'poolai-account');
  assert(session.loginMethodFor('123').isEmpty);
  assert(session.loginMethodFor('789').isEmpty);
  assert(session.loginMethodFor('999').isEmpty);
  responses['devices']!['directory']['devices'][2] =
      {'current': false, 'remote_id': '789', 'incoming': true};
  assert(await session.resolveLoginMethod('789') == 'poolai-account');
  assert(await session.resolveLoginMethod('999') == '');
  assert(!session.controlExpired && !session.renewable);
  responses['current']!['status']['renewable'] = true;
  await session.run('current');
  assert(session.renewable && session.incoming);
  // The local clock can be far ahead of a valid server-side login.
  responses['current']!['status'].addAll({
    'server_time': 1000, 'expires': 4600, 'control_until': 1600,
  });
  await session.run('current');
  assert(session.incoming && !session.expireIfDue() && !session.controlExpired);
  responses['current']!['status']['control_until'] = 1;
  await session.run('current');
  assert(session.controlExpired && !session.renewable && !session.incoming && session.account == 'test');
  assert(session.devices!.first['incoming'] == false);
  responses['current'] = {'state': 'error', 'reason': 'unavailable'};
  await session.run('current');
  assert(session.account == 'test' && session.error != null);
  await session.run('logout');
  assert(session.loginMethodFor('456').isEmpty && !session.controlExpired);
  assert(await session.resolveLoginMethod('789') == null);
  assert(
      session.devices == null && session.account == null && !session.incoming);
  responses['current'] = {
    'state': 'signed_in',
    'status': {'account_name': 'expired', 'logged_in': true, 'expires': 1}
  };
  await session.run('current');
  assert(session.account == null && session.devices == null && !session.busy);
  responses['current'] = {
    'state': 'signed_in',
    'status': {
      'account_name': 'restored',
      'logged_in': true,
      'expires': DateTime.now().millisecondsSinceEpoch ~/ 1000 + 60
    }
  };
  await session.run('current');
  assert(session.account == 'restored');
  responses['current'] = {'state': 'error', 'reason': 'denied'};
  await session.run('current');
  assert(session.account == null && session.devices == null);
  final build = {'platform': 'macos', 'arch': 'aarch64', 'version': '1.5.6'};
  Map release(String version, String platform, String arch,
          [String channel = 'stable']) =>
      {
        'version': version,
        'channel': channel,
        'artifacts': [
          {'platform': platform, 'arch': arch}
        ]
      };
  final candidates = [
    release('1.5.5', 'macos', 'aarch64'),
    release('1.5.6', 'macos', 'aarch64'),
    release('1.6.0', 'macos', 'x86_64'),
    release('1.6.0', 'windows', 'aarch64'),
    release('1.6.0', 'macos', 'aarch64', 'preview')
  ];
  final catalog = {'schema_version': 1, 'releases': candidates};
  assert(newestDeskVersion(build, catalog) == null);
  assert(
      newestDeskVersion({...build, 'channel': 'preview'}, catalog) == '1.6.0');
  final history = {
    'schema_version': 1,
    'releases': [
      release('1.5.5-preview.macos.20261216', 'macos', 'aarch64', 'preview'),
      release('broken', 'macos', 'aarch64', 'preview'),
      release('1.5.7-preview.75', 'macos', 'aarch64', 'preview'),
      release('1.5.8-preview.76', 'macos', 'aarch64'),
    ]
  };
  assert(
      newestDeskVersion({...build, 'channel': 'preview'}, history) == '1.5.7');
  assert(newestDeskVersion(build, history) == null);
  assert(newestDeskVersion(
          {...build, 'channel': 'preview', 'version': '1.5.7'}, history) ==
      null);
  candidates.addAll([
    release('1.5.10', 'macos', 'aarch64'),
    release('1.5.9', 'macos', 'aarch64'),
    release('1.5.7', 'android', 'universal')
  ]);
  assert(newestDeskVersion(build, catalog) == '1.5.10');
  assert(
      newestDeskVersion({...build, 'platform': 'android'}, catalog) == '1.5.7');
  print('SESSION_DIRECTORY_LOGOUT_UPDATE_SELECTION_PASS');
}
