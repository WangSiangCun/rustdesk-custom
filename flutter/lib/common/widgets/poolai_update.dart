import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;
import 'poolai_session.dart';

const _timeout = Duration(seconds: 15);
Future<http.StreamedResponse> _request(http.Client client, Uri uri) async {
  final request = http.Request('GET', uri)..followRedirects = false;
  request.headers['User-Agent'] = 'PoolAIDesk-Updater';
  final r = await client.send(request).timeout(_timeout);
  if (r.statusCode != 200) throw const FormatException();
  return r;
}

Future<dynamic> deskJson(http.Client client, Uri uri) async {
  final bytes = <int>[];
  final r = await _request(client, uri);
  await for (final block in r.stream.timeout(_timeout)) {
    if (bytes.length + block.length > 1048576) throw const FormatException();
    bytes.addAll(block);
  }
  return jsonDecode(utf8.decode(bytes));
}

const _releases = '/repos/WangSiangCun/rustdesk-custom/releases';

// Read only canonical product tags and filenames from the project's public releases.
// The independently fetched per-tag metadata is still checked before a download.
Future<Map> discoverDeskUpdates(http.Client client) async {
  try {
    final data = await deskJson(
        client, Uri.https('poolai.online', '/releases/index.json'));
    if (data is Map && data['schema_version'] == 1 && data['releases'] is List)
      return data;
    throw const FormatException();
  } on Exception {
    final entries = await deskJson(
            client, Uri.https('api.github.com', _releases, {'per_page': '12'}))
        as List;
    final releases = <Map>[];
    for (final entry in entries) {
      if (entry['draft'] != false || entry['prerelease'] is! bool) continue;
      final tag = entry['tag_name'] as String;
      final match =
          RegExp(r'^poolai-v(\d{1,8}\.\d{1,8}\.\d{1,8})(-preview\.\d+)?$')
              .firstMatch(tag);
      if (match == null || (match[2] != null) != entry['prerelease']) continue;
      final version = match[1]!;
      final artifacts = <Map>[];
      for (final a in entry['assets'] as List) {
        final name = a['name'];
        final target = <String, List<String>>{
          'PoolAIDesk-$version-windows-x86_64.exe': ['windows', 'x86_64'],
          'PoolAIDesk-$version-macos-aarch64.dmg': ['macos', 'aarch64'],
          'PoolAIDesk-$version-universal.apk': ['android', 'universal'],
        }[name];
        if (target == null ||
            a['state'] != 'uploaded' ||
            a['digest'] is! String ||
            !RegExp(r'^sha256:[0-9a-f]{64}$').hasMatch(a['digest'])) continue;
        artifacts.add({
          'file_name': name,
          'platform': target[0],
          'arch': target[1],
          'size': a['size'],
          'sha256': a['digest'].substring(7),
          'url': '/downloads/$tag/$name'
        });
      }
      if (artifacts.isNotEmpty)
        releases.add({
          'version': version,
          'channel': entry['prerelease'] ? 'preview' : 'stable',
          'id': tag,
          'artifacts': artifacts
        });
    }
    if (releases.isEmpty) throw const FormatException();
    return {'schema_version': 1, 'releases': releases};
  }
}

class DeskPackage {
  final String version, name, digest, tag;
  final int size;
  final bool preview;
  DeskPackage._(
      this.version, this.name, this.digest, this.tag, this.size, this.preview);

  static DeskPackage? select(Map build, Map catalog) {
    final version = newestDeskVersion(build, catalog);
    if (version == null) return null;
    final suffix = const {
      'windows:x86_64': 'windows-x86_64.exe',
      'macos:aarch64': 'macos-aarch64.dmg',
      'android:universal': 'universal.apk'
    }[build['platform'] == 'android'
        ? 'android:universal'
        : "${build['platform']}:${build['arch']}"];
    if (suffix == null) return null;
    final name = 'PoolAIDesk-$version-$suffix';
    for (final channel in [
      'stable',
      if (build['channel'] == 'preview') 'preview'
    ]) {
      for (final r in catalog['releases'] as List) {
        if (deskReleaseVersion(r) != version || r['channel'] != channel)
          continue;
        final tag = r['id'] as String;
        if (!RegExp(r'^[A-Za-z0-9._-]{1,96}$').hasMatch(tag) ||
            !tag.startsWith('poolai-v$version') ||
            (tag != 'poolai-v$version' && !tag.startsWith('poolai-v$version-')))
          continue;
        for (final a in r['artifacts'] as List) {
          if (a['platform'] != build['platform'] ||
              a['file_name'] != name ||
              a['arch'] !=
                  (build['platform'] == 'android'
                      ? 'universal'
                      : build['arch'])) continue;
          final size = a['size'] as int;
          final hash = a['sha256'] as String;
          if (a['url'] != '/downloads/$tag/$name' ||
              size <= 0 ||
              size > 536870912 ||
              !RegExp(r'^[0-9a-f]{64}$').hasMatch(hash))
            throw const FormatException();
          return DeskPackage._(
              version, name, hash, tag, size, channel == 'preview');
        }
      }
    }
    throw const FormatException();
  }

  Future<http.StreamedResponse> _download(
      http.Client client, Object? assetId) async {
    try {
      return await _request(
          client, Uri.https('poolai.online', '/downloads/$tag/$name'));
    } on Exception {
      if (assetId is! int || assetId <= 0) throw const FormatException();
      final url = Uri.https('api.github.com', '$_releases/assets/$assetId');
      final request = http.Request('GET', url)..followRedirects = false;
      request.headers['Accept'] = 'application/octet-stream';
      request.headers['User-Agent'] = 'PoolAIDesk-Updater';
      final redirect = await client.send(request).timeout(_timeout);
      if (redirect.statusCode == 200) return redirect;
      if (redirect.statusCode != 302) throw const FormatException();
      final target = Uri.parse(redirect.headers['location'] ?? '');
      if (target.scheme != 'https' ||
          target.host != 'release-assets.githubusercontent.com' ||
          target.port != 443 ||
          target.userInfo.isNotEmpty ||
          target.hasFragment) throw const FormatException();
      await redirect.stream.drain<void>().timeout(_timeout);
      return _request(client, target);
    }
  }

  Future<bool> matches(File file) async =>
      await FileSystemEntity.type(file.path, followLinks: false) ==
          FileSystemEntityType.file &&
      await file.length() == size &&
      (await sha256.bind(file.openRead()).first).toString() == digest;

  // Never run a program supplied by the catalog. Only stage cross-checked packages.
  Future<File> stage(http.Client client, Directory cache) async {
    final release = await deskJson(
        client,
        Uri.https('api.github.com',
            '/repos/WangSiangCun/rustdesk-custom/releases/tags/$tag'));
    if (release['draft'] != false ||
        release['prerelease'] != preview ||
        release['tag_name'] != tag) throw const FormatException();
    final asset =
        (release['assets'] as List).singleWhere((a) => a['name'] == name);
    if (asset['state'] != 'uploaded' ||
        asset['size'] != size ||
        asset['digest'] != 'sha256:$digest') throw const FormatException();
    final dir = Directory('${cache.path}/poolai-updates');
    await dir.create(recursive: true);
    final ready = File('${dir.path}/$name');
    if (await matches(ready)) return ready;
    final tmp = await dir.createTemp('staging-');
    final part = File('${tmp.path}/download.part');
    try {
      final r = await _download(client, asset['id']);
      if (r.contentLength != null && r.contentLength != size)
        throw const FormatException();
      var count = 0;
      final sink = await part.open(mode: FileMode.write);
      try {
        await for (final block in r.stream.timeout(_timeout)) {
          count += block.length;
          if (count > size) throw const FormatException();
          await sink.writeFrom(block);
        }
        await sink.flush();
      } finally {
        await sink.close();
      }
      if (count != size || !await matches(part)) throw const FormatException();
      return await part.rename(ready.path);
    } finally {
      if (await part.exists()) await part.delete();
      await tmp.delete();
    }
  }
}
