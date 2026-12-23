import 'dart:async';
import 'dart:io';
import 'package:flutter/services.dart' show MethodChannel;
import 'package:path_provider/path_provider.dart';
import 'package:device_info_plus/device_info_plus.dart';
import 'poolai_update.dart';
import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:http/http.dart' as http;
import 'package:url_launcher/url_launcher.dart';
import 'package:window_manager/window_manager.dart';
import '../../common.dart' show globalKey, isDesktop, isWeb, gFFI;
import 'poolai_session.dart';
import 'poolai_presence.dart';
import 'poolai_workspace.dart';

bool get isPoolDesk =>
    !isWeb &&
    bind.mainGetBuildinOption(key: 'poolai-product-name') == 'PoolAIDesk';
const _mint = Color(0xff5eead4),
    _violet = Color(0xff0f766e),
    _bg = Color(0xff0b1220),
    _panel = Color(0xff111827);
final _changes = ValueNotifier<int>(0);
final _presence = DeskPresence((ids) => bind.queryOnlines(ids: ids));
const _presenceEvent = 'callback_query_onlines';
const _presenceOwner = 'poolai-device-directory';

void _refreshDirectory() {
  _presence.refresh();
  unawaited(_session.run('current'));
}
Future<Map<String, dynamic>> _native(String cmd) async =>
    jsonDecode(await bind.mainGetCommon(key: 'poolai-desk:$cmd'))
        as Map<String, dynamic>;
final _session = DeskSession(
    _native,
    (url) => launchUrl(url, mode: LaunchMode.externalApplication),
    () => _changes.value++);
bool get hasDeskAccount => _session.account != null;

// A directory entry selects a login flow, never authorizes a session.
Future<String?> deskLoginMethod(String id) async {
  final method = await _session.resolveLoginMethod(id);
  if (method == null) return null;
  if (method.isNotEmpty && _session.controlExpired) {
    deskDialog();
    return null;
  }
  return method;
}

ThemeData deskTheme(ThemeData base) => base.copyWith(
    scaffoldBackgroundColor: _bg,
    canvasColor: _bg,
    cardColor: _panel,
    primaryColor: _violet,
    dividerColor: const Color(0xff394150),
    appBarTheme: base.appBarTheme.copyWith(backgroundColor: _panel),
    colorScheme: base.colorScheme.copyWith(
        primary: const Color(0xff5eead4), surface: _panel, secondary: _mint),
    inputDecorationTheme:
        base.inputDecorationTheme.copyWith(fillColor: const Color(0xff1f2937)));
const _updateKey = 'poolai-auto-update';
String? _update, _build;
bool _auto = true, _checking = false, _downloading = false;
String? _updateError;
bool _opening = false;
File? _ready;
DeskPackage? _package;
http.Client? _downloader;
Future<void> _loadInstalledVersion() async {
  try {
    final version = await bind.mainGetVersion();
    if (version.isNotEmpty && _build == null) {
      _build = version;
      _changes.value++;
    }
  } catch (_) {
    // Manual check can still obtain the version from the native build metadata.
  }
}

Future<void> _check({bool manual = false}) async {
  if (_checking || _opening || (!manual && !_auto)) return;
  _checking = true;
  _updateError = null;
  _changes.value++;
  final client = http.Client();
  _downloader = client;
  try {
    final build = await _native('build');
    _build = build['version'];
    final catalog = await discoverDeskUpdates(client);
    _update = newestDeskVersion(build, catalog);
    _ready = null;
    _package = DeskPackage.select(build, catalog);
    if (_package != null && (_auto || manual)) {
      _downloading = true;
      _changes.value++;
      _ready = await _package!.stage(client, await getTemporaryDirectory());
    }
  } catch (_) {
    if (manual || _auto) {
      _updateError = _downloading ? '下载或校验失败，请重试' : '检查更新失败，请重试';
    }
  } finally {
    client.close();
    _downloader = null;
    _checking = false;
    _downloading = false;
    _changes.value++;
  }
}

Future<void> _toggleUpdate(bool value) async {
  try {
    await bind.mainSetLocalOption(key: _updateKey, value: value ? 'Y' : 'N');
    _auto = value;
    if (!value) {
      _updateError = null;
      _downloader?.close();
      if (_build == null) unawaited(_loadInstalledVersion());
    }
    _changes.value++;
    if (value) await _check();
  } catch (_) {
    _updateError = '自动更新设置保存失败，请重试';
    _changes.value++;
  }
}

Future<void> _showUpdate() async {
  if (_checking || _opening) return;
  final file = _ready;
  final package = _package;
  _opening = true;
  _changes.value++;
  try {
    if (file == null || package == null || !await package.matches(file)) {
      _ready = null;
      throw const FormatException();
    }
    if (Platform.isAndroid) {
      if (await const MethodChannel('mChannel')
              .invokeMethod<bool>('poolai_update', package.name) !=
          true) {
        throw const FormatException();
      }
    } else if (Platform.isWindows) {
      // A normal portable launch would open a second desktop instead of setup.
      await Process.start(file.absolute.path, const ['--install'],
          mode: ProcessStartMode.detached);
    } else if (Platform.isMacOS) {
      if (!await launchUrl(file.absolute.uri,
          mode: LaunchMode.externalApplication)) throw const FormatException();
    } else {
      throw const FormatException();
    }
    _updateError = null;
  } catch (_) {
    _updateError = _ready == null ? '安装包校验失败，请重新下载' : '打开安装包失败，请重试';
  } finally {
    _opening = false;
    _changes.value++;
  }
}

class _DeskGrid extends CustomPainter {
  const _DeskGrid();
  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()..color = const Color(0x17735ea3);
    for (double x = 0; x < size.width; x += 22) {
      canvas.drawLine(Offset(x, 0), Offset(x, size.height), paint);
    }
    for (double y = 0; y < size.height; y += 22) {
      canvas.drawLine(Offset(0, y), Offset(size.width, y), paint);
    }
  }

  @override
  bool shouldRepaint(_DeskGrid oldDelegate) => false;
}

DeskAccess? _missingAccess() {
  if (!bind.isOutgoingOnly()) {
    if (!bind.mainIsCanScreenRecording(prompt: false)) return DeskAccess.screen;
    if (!bind.mainIsProcessTrusted(prompt: false)) return DeskAccess.accessibility;
  }
  if (!bind.mainIsCanInputMonitoring(prompt: false)) return DeskAccess.input;
  return null;
}

Future<void> _requestAccess(DeskAccess access) async {
  final granted = switch (access) {
    DeskAccess.screen => bind.mainIsCanScreenRecording(prompt: true),
    DeskAccess.accessibility => bind.mainIsProcessTrusted(prompt: true),
    DeskAccess.input => bind.mainIsCanInputMonitoring(prompt: true),
  };
  if (granted || _missingAccess() != access) return;
  const privacy = 'x-apple.systempreferences:com.apple.preference.security';
  final pane = switch (access) {
    DeskAccess.screen => 'Privacy_ScreenCapture',
    // On 27.3 the old Accessibility link opens an unrelated, read-only list.
    DeskAccess.accessibility => null,
    DeskAccess.input => 'Privacy_ListenEvent',
  };
  for (final link in [if (pane != null) '$privacy?$pane', privacy]) {
    try {
      if (await launchUrl(Uri.parse(link), mode: LaunchMode.externalApplication)) return;
    } catch (_) {
      // Try the privacy overview when the individual pane is unavailable.
    }
  }
  throw StateError('System Settings unavailable');
}

class DeskGate extends StatefulWidget {
  final Widget child;
  const DeskGate({super.key, required this.child});
  @override
  State<DeskGate> createState() => _GateState();
}

class _GateState extends State<DeskGate> with WidgetsBindingObserver {
  late final Timer _refresh, _updates;
  bool _wasSignedIn = false;
  String _controlPane = '键盘与鼠标控制（名称随系统版本而异）';

  Future<void> _loadControlPane() async {
    try {
      final mac = await DeviceInfoPlugin().macOsInfo;
      if (mounted) setState(() => _controlPane = deskControlPane(mac.majorVersion, mac.minorVersion));
    } catch (_) {
      if (mounted) setState(() => _controlPane = '系统与 App 保护覆盖、设备控制和数据访问或辅助功能');
    }
  }

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _changes.addListener(_onChange);
    platformFFI.registerEventHandler(_presenceEvent, _presenceOwner,
        (event) async => _presence.receive(event));
    _presence.pause(false);
    _presence.follow(_session.account, _session.devices);
    if (Platform.isMacOS) unawaited(_loadControlPane());
    _refresh = Timer.periodic(const Duration(minutes: 2), (_) => _sync());
    _auto = bind.mainGetLocalOption(key: _updateKey) != 'N';
    _updates = Timer.periodic(const Duration(hours: 6), (_) => _check());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _session.run('current');
        if (_auto) {
          _check();
        } else {
          _loadInstalledVersion();
        }
      }
    });
  }

  void _onChange() {
    _presence.follow(_session.account, _session.devices);
    if (_wasSignedIn && _session.account == null) {
      globalKey.currentState?.popUntil((route) => route.isFirst);
    }
    _wasSignedIn = _session.account != null;
  }

  void _sync() {
    if (!_session.expireIfDue() &&
        (_session.account != null || !_session.initialized))
      _session.run('current');
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _presence.pause(state != AppLifecycleState.resumed);
    if (state == AppLifecycleState.resumed) _sync();
  }

  @override
  void dispose() {
    _refresh.cancel();
    _updates.cancel();
    platformFFI.unregisterEventHandler(_presenceEvent, _presenceOwner);
    _presence.follow(null, null);
    _changes.removeListener(_onChange);
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<int>(
      valueListenable: _changes,
      builder: (context, _, __) => _session.account != null
          ? isDesktop && !isWeb && Platform.isMacOS
              ? DeskAccessGate(check: _missingAccess, request: _requestAccess, controlPane: _controlPane, child: widget.child)
              : widget.child
          : Scaffold(
              backgroundColor: _bg,
              body: SafeArea(
                  child: Column(children: [
                if (isDesktop)
                  Row(children: [
                    Expanded(
                        child:
                            DragToMoveArea(child: const SizedBox(height: 42))),
                    IconButton(
                        onPressed: () => windowManager.minimize(),
                        icon: const Icon(Icons.remove, color: Colors.white70)),
                    IconButton(
                        onPressed: () => windowManager.hide(),
                        icon: const Icon(Icons.close, color: Colors.white70))
                  ]),
                const Expanded(
                    child: CustomPaint(
                        painter: _DeskGrid(),
                        child: Center(
                            child: SingleChildScrollView(
                                padding: EdgeInsets.all(18),
                                child: PoolAIDeskAccount()))))
              ]))));
}

Future<bool?> deskDialog() async {
  final context = globalKey.currentState?.overlay?.context;
  if (context == null) return false;
  await showDialog<void>(
      context: context,
      builder: (context) => Dialog(
          backgroundColor: _panel,
          insetPadding: const EdgeInsets.all(14),
          child: const SingleChildScrollView(
              child: PoolAIDeskAccount(close: true))));
  return false; // This dialog never provisions an upstream RustDesk token.
}

class DeskDirectory extends StatelessWidget {
  final ValueChanged<String> onConnect;
  final Map<String, String> knownPlatforms;
  const DeskDirectory({super.key, required this.onConnect, this.knownPlatforms = const {}});

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<int>(
      valueListenable: _changes,
      builder: (context, _, __) => ValueListenableBuilder<Map<String, bool>>(
          valueListenable: _presence,
          builder: (context, presence, child) => DeskDevices(
          presence: presence,
          devices: _session.devices?.map((d) => <String, dynamic>{
              ...d,
              'knownPlatform': knownPlatforms[d['remote_id']],
            }).toList(),
          busy: _session.busy,
          truncated: _session.truncated,
          error: _session.error,
          refresh: _refreshDirectory,
          onConnect: onConnect)));
}

class DeskAccountButton extends StatelessWidget {
  const DeskAccountButton({super.key});
  @override
  Widget build(BuildContext context) => ValueListenableBuilder<int>(
      valueListenable: _changes,
      builder: (context, _, __) => TextButton.icon(
          onPressed: deskDialog,
          icon: Tooltip(
              message: _update == null ? '我的设备' : '发现新版本 v$_update',
              child: Badge(
                  isLabelVisible: _update != null,
                  backgroundColor: Colors.redAccent,
                  child: const Icon(Icons.devices_rounded, color: _mint, size: 19))),
          style: TextButton.styleFrom(
              backgroundColor: _panel, foregroundColor: Colors.white),
          label: ConstrainedBox(
              constraints: BoxConstraints(maxWidth: isDesktop ? 270 : 112),
              child: Text(
                  _session.account ?? '我的设备',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis))));
}

class PoolAIDeskAccount extends StatelessWidget {
  final bool close;
  const PoolAIDeskAccount({super.key, this.close = false});
  @override
  Widget build(BuildContext context) => ValueListenableBuilder<int>(
      valueListenable: _changes,
      builder: (context, _, __) {
        final s = _session;
        final signed = s.account != null;
        final known = <String, String>{
          if (signed && isDesktop)
            for (final peer in gFFI.recentPeersModel.peers)
              if (peer.platform.isNotEmpty) peer.id: peer.platform,
        };
        return Theme(
            data: ThemeData.dark(useMaterial3: true).copyWith(
                colorScheme:
                    const ColorScheme.dark(primary: _mint, surface: _panel)),
            child: Container(
                width: 460,
                padding: const EdgeInsets.all(22),
                decoration: BoxDecoration(
                    color: _panel,
                    border: Border.all(color: const Color(0xff334155)),
                    borderRadius: BorderRadius.circular(14)),
                child: DefaultTextStyle(
                    style: const TextStyle(
                        fontSize: 14, height: 1.5, color: Colors.white70),
                    child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Row(children: [
                            SvgPicture.asset('assets/icon.svg',
                                width: 34, height: 34),
                            const SizedBox(width: 10),
                            const Expanded(
                                child: Text('PoolAIDesk',
                                    style: TextStyle(
                                        fontSize: 19,
                                        fontWeight: FontWeight.w700,
                                        color: Colors.white))),
                            if (close)
                              IconButton(
                                  onPressed: () => Navigator.pop(context),
                                  icon: const Icon(Icons.close))
                          ]),
                          const SizedBox(height: 22),
                          Text(s.account ?? '登录 PoolAI',
                              style: const TextStyle(
                                  fontSize: 21,
                                  fontWeight: FontWeight.w600,
                                  color: Colors.white)),
                          if (!signed && s.pendingKey == null)
                            const Text('使用中转站账号登录。电脑登录时默认申请同账号免确认，授权有效期间首次连接也无需对方接受。'),
                          if (signed) ...[
                            const SizedBox(height: 12),
                            Row(children: [
                              const Expanded(
                                  child: Text('我的设备',
                                      style: TextStyle(color: _mint))),
                              IconButton(
                                  tooltip: '刷新设备',
                                  onPressed:
                                      s.busy ? null : _refreshDirectory,
                                  icon: const Icon(Icons.refresh))
                            ]),
                            for (final d
                                in s.devices ?? const <Map<String, dynamic>>[])
                              Builder(builder: (_) {
                                    final label = deskDeviceLabel(d, knownPlatform: known[d['remote_id']]);
                                    return ListTile(
                                      contentPadding: EdgeInsets.zero,
                                      leading: Icon(label.icon),
                                      title: Text(d['current'] == true
                                          ? '本机 · ${label.title}'
                                          : label.title),
                                      subtitle: Column(
                                        mainAxisSize: MainAxisSize.min,
                                        crossAxisAlignment: CrossAxisAlignment.start,
                                        children: [
                                          ValueListenableBuilder<Map<String, bool>>(
                                            valueListenable: _presence,
                                            builder: (_, state, child) => DeskPresenceLabel(
                                                state[d['remote_id']?.toString().trim()]),
                                          ),
                                          SelectableText([
                                            if (label.title != label.system) label.system,
                                            d['remote_id'],
                                          ].join(' · ')),
                                        ],
                                      ),
                                      trailing: d['current'] == true
                                          ? null
                                          : Text(deskDeviceAccess(d)),
                                    );
                                  }),
                            if (s.truncated) const Text('仅显示最近授权的 64 台设备'),
                            if (isDesktop && s.pendingKey == null)
                              if (s.controlExpired) ...[
                                const Text('本机免确认已过期，账号仍在线。',
                                    style: TextStyle(color: _mint)),
                                OutlinedButton(
                                    onPressed: s.busy
                                        ? null
                                        : () => s.run('enable-incoming'),
                                    child: const Text('重新授权本机')),
                              ] else
                                SwitchListTile.adaptive(
                                    contentPadding: EdgeInsets.zero,
                                    value: s.incoming,
                                    title: const Text('允许同账号设备免确认连接本机'),
                                    subtitle: Text(s.incoming
                                        ? (s.renewable
                                            ? '登录有效时自动续期。同账号设备首次连接也无需点接受。'
                                            : '当前为限时登录。升级后可自动续期。')
                                        : '已关闭。连接本机时需要手动接受。'),
                                    onChanged: s.busy
                                        ? null
                                        : (v) => s.run(v
                                            ? 'enable-incoming'
                                            : 'disable-incoming')),
                            if (isDesktop && s.pendingKey == null && s.incoming && !s.renewable && !s.controlExpired)
                              OutlinedButton(
                                  onPressed: s.busy ? null : () => s.run('upgrade-login'),
                                  child: const Text('在浏览器确认并保持登录')),
                          ],
                          const SizedBox(height: 14),
                          if (s.pendingKey != null) ...[
                            const Text('等待浏览器确认',
                                style: TextStyle(color: _mint)),
                            const Text('请在浏览器核对本机公钥并确认，完成后这里会自动更新。'),
                            SelectableText(s.pendingKey!),
                            TextButton(
                                onPressed: s.cancel, child: const Text('取消授权'))
                          ],
                          if (s.busy)
                            const LinearProgressIndicator(color: _mint),
                          if (s.error != null)
                            Padding(
                                padding:
                                    const EdgeInsets.symmetric(vertical: 12),
                                child: Text(s.error!,
                                    style: const TextStyle(
                                        color: Color(0xffffb8ad)))),
                          if (signed)
                            OutlinedButton(
                                onPressed:
                                    s.busy ? null : () => s.run('logout'),
                                child: const Text('退出登录'))
                          else if (!s.busy)
                            FilledButton(
                                style: FilledButton.styleFrom(
                                    backgroundColor: _violet,
                                    foregroundColor: Colors.white),
                                onPressed: () =>
                                    s.run(s.initialized ? 'begin' : 'current'),
                                child: Text(
                                    s.initialized ? '使用中转站账号登录' : '重新验证账号')),
                          if (!signed && !s.busy && s.initialized)
                            TextButton(
                                onPressed: () async {
                                  try {
                                    if (await launchUrl(
                                        Uri.https('poolai.chat', '/register'),
                                        mode: LaunchMode.externalApplication))
                                      return;
                                  } catch (_) {}
                                  if (context.mounted)
                                    ScaffoldMessenger.maybeOf(context)
                                        ?.showSnackBar(const SnackBar(
                                            content: Text(
                                                '请在浏览器中访问 poolai.chat/register')));
                                },
                                child: const Text('注册中转站账号')),
                          SwitchListTile.adaptive(
                              contentPadding: EdgeInsets.zero,
                              title: const Text('自动更新'),
                              subtitle: Text(Platform.isIOS
                                  ? '自动检查并提醒；iOS 安装包需自行签名安装'
                                  : '自动检查并下载，安装前由你确认'),
                              value: _auto,
                              onChanged: _toggleUpdate),
                          Text('当前版本 v${_build ?? "—"}'),
                          if (_update != null)
                            Text('发现新版本 v$_update',
                                style: const TextStyle(color: _mint)),
                          if (_updateError != null)
                            Text(_updateError!,
                                style: const TextStyle(color: Color(0xffffb8ad))),
                          TextButton(
                              onPressed: _checking || _opening
                                  ? null
                                  : _ready != null
                                      ? _showUpdate
                                      : () => _check(manual: true),
                              child: Text(_opening
                                  ? '正在打开安装包…'
                                  : _checking
                                      ? (_downloading
                                          ? '正在下载并校验 $_update…'
                                          : '正在检查更新…')
                                      : _ready != null
                                          ? '打开安装包（需确认安装）'
                                          : _updateError != null
                                              ? '重试更新'
                                              : '检查更新')),
                          if (_update != null && _ready == null && !_checking)
                            TextButton(
                                onPressed: () => launchUrl(
                                    Uri.https('poolai.online', '/releases/'),
                                    mode: LaunchMode.externalApplication),
                                child: Text('查看版本 $_update'))
                        ]))));
      });
}
