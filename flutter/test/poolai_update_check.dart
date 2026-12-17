import 'dart:convert';
import 'dart:io';
import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:flutter_hbb/common/widgets/poolai_update.dart';

Future<void> main() async {
  final dir = await Directory.systemTemp.createTemp('poolai-download-test-');
  const name = 'PoolAIDesk-1.5.8-universal.apk';
  const tag = 'poolai-v1.5.8-preview.76';
  const build = {
    'version': '1.5.7',
    'channel': 'preview',
    'platform': 'android',
    'arch': 'aarch64'
  };
  final hash = sha256.convert([1, 2, 3]).toString();
  final item = {
    'file_name': name,
    'url': '/downloads/$tag/$name',
    'size': 3,
    'sha256': hash,
    'platform': 'android',
    'arch': 'universal'
  };
  final catalog = {
    'schema_version': 1,
    'releases': [
      {
        'id': tag,
        'version': '1.5.8',
        'channel': 'preview',
        'artifacts': [item]
      }
    ]
  };
  int count = 0;
  var content = [1, 2, 3];
  var digest = 'invalid';
  final client = MockClient((request) async {
    if (request.url.host == 'api.github.com')
      return http.Response(
          jsonEncode({
            'draft': false,
            'prerelease': true,
            'tag_name': tag,
            'assets': [
              {
                'id': 735,
                'name': name,
                'size': 3,
                'state': 'uploaded',
                'digest': 'sha256:$digest'
              }
            ]
          }),
          200);
    assert(
        request.url.toString() == 'https://poolai.online/downloads/$tag/$name');
    count++;
    return http.Response.bytes(content, 200);
  });
  try {
    final feed = {
      'tag_name': tag,
      'draft': false,
      'prerelease': true,
      'assets': [
        {
          'id': 735,
          'name': name,
          'size': 3,
          'state': 'uploaded',
          'digest': 'sha256:$hash'
        }
      ]
    };
    var badRedirect = true;
    final backup = MockClient((req) async {
      switch (req.url.host) {
        case 'poolai.online':
          throw const SocketException('offline');
        case 'api.github.com':
          if (req.url.path.endsWith('/releases/assets/735')) {
            assert(req.headers['Accept'] == 'application/octet-stream');
            assert(!req.followRedirects);
            return http.Response('', 302, headers: {
              'location': badRedirect
                  ? 'https://example.org/not-a-package'
                  : 'https://release-assets.githubusercontent.com/release'
            });
          }
          return http.Response(
              jsonEncode(req.url.path.endsWith('/releases') ? [feed] : feed),
              200);
        case 'release-assets.githubusercontent.com':
          return http.Response.bytes([1, 2, 3], 200);
        default:
          throw StateError('untrusted redirect');
      }
    });
    final backupCatalog = await discoverDeskUpdates(backup);
    final fallback = DeskPackage.select(build, backupCatalog)!;
    assert(DeskPackage.select({...build, 'channel': 'stable'}, backupCatalog) ==
        null);
    final backupDir = Directory('${dir.path}/offline');
    try {
      await fallback.stage(backup, backupDir);
      throw StateError('unexpected redirect');
    } on FormatException {
      badRedirect = false;
    }
    final staged = await fallback.stage(backup, backupDir);
    assert(await fallback.matches(staged));
    backup.close();
    print(
        'PASS offline catalog, exact release tag, trusted redirect and digest');
    final pkg = DeskPackage.select(build, catalog)!;
    assert(
        DeskPackage.select({...build, 'channel': 'stable'}, catalog) == null);
    Future<void> reject() async {
      try {
        await pkg.stage(client, dir);
        throw StateError('invalid download accepted');
      } on FormatException {
        assert(!File('${dir.path}/poolai-updates/$name').existsSync());
      }
    }

    await reject();
    assert(count == 0);
    digest = hash;
    for (final payload in [
      [1, 2],
      [1, 2, 3, 4],
      [9, 9, 9]
    ]) {
      content = payload;
      await reject();
    }
    content = [1, 2, 3];
    final file = await pkg.stage(client, dir);
    assert(await pkg.matches(file));
    final before = count;
    await pkg.stage(client, dir);
    assert(count == before);
    await file.writeAsBytes([0]);
    assert(!await pkg.matches(file));
    await pkg.stage(client, dir);
    assert(count == before + 1 && await pkg.matches(file));
    item['url'] = 'https://example.org/other';
    try {
      DeskPackage.select(build, catalog);
      throw StateError('foreign URL');
    } on FormatException {}
    print(
        'PASS preview/stable, independent digest, short/oversize/corrupt download, verified cache, recovery, URL policy');
  } finally {
    client.close();
    await dir.delete(recursive: true);
  }
}
