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

Future<Map> deskJson(http.Client client, Uri uri) async {
  final bytes = <int>[];
  final r = await _request(client, uri);
  await for (final block in r.stream.timeout(_timeout)) {
    if (bytes.length + block.length > 1048576) throw const FormatException();
    bytes.addAll(block);
  }
  return jsonDecode(utf8.decode(bytes)) as Map;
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
        if (r['version'] != version || r['channel'] != channel) continue;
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
      final r = await _request(
          client, Uri.https('poolai.online', '/downloads/$tag/$name'));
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
