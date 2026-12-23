import 'dart:async';
import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/material.dart';

enum DeskAccess {
  screen('屏幕录制', '允许对方查看这台 Mac 的屏幕。'),
  accessibility('辅助功能', '允许已授权的远程连接操作键盘和鼠标。'),
  input('输入监控', '用于在远程桌面中传递键盘快捷键。');

  const DeskAccess(this.label, this.detail);
  final String label, detail;
}

String deskControlPane(int major, int minor) {
  if (major > 27 || major == 27 && minor >= 3) return '系统与 App 保护覆盖';
  if (major == 27) return '设备控制和数据访问';
  return '辅助功能';
}

String deskDeviceAccess(Map<String, dynamic> device) =>
    device['incoming'] == true ? '同账号验证后免确认' : '需对方接受';

/// Render the gate in the signed-in subtree. No navigator route can survive logout.
class DeskAccessGate extends StatefulWidget {
  final DeskAccess? Function() check;
  final Future<void> Function(DeskAccess) request;
  final Widget child;
  final String controlPane;
  const DeskAccessGate(
      {super.key,
      this.controlPane = '辅助功能',
      required this.check,
      required this.request,
      required this.child});
  @override
  State<DeskAccessGate> createState() => _DeskAccessGateState();
}

class _DeskAccessGateState extends State<DeskAccessGate>
    with WidgetsBindingObserver {
  DeskAccess? missing;
  Timer? retry;
  bool asking = false, failed = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    missing = widget.check();
    _watch();
  }

  void _watch() {
    if (missing == null) {
      retry?.cancel();
      retry = null;
    } else {
      retry ??= Timer.periodic(const Duration(seconds: 2), (_) => _refresh());
    }
  }

  void _refresh() {
    final next = widget.check();
    if (missing == next) return;
    setState(() {
      missing = next;
      failed = false;
    });
    _watch();
  }

  Future<void> _ask() async {
    final before = missing;
    _refresh();
    if (asking || before == null || before != missing) return;
    setState(() {
      asking = true;
      failed = false;
    });
    try {
      await widget.request(before);
    } catch (_) {
      if (mounted && missing == before) failed = true;
    } finally {
      if (mounted) {
        setState(() => asking = false);
        _refresh();
      }
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) _refresh();
  }

  @override
  void dispose() {
    retry?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final access = missing;
    if (access == null) return widget.child;
    final control = access == DeskAccess.accessibility;
    final pane = control ? widget.controlPane : access.label;
    final split = control && pane == '系统与 App 保护覆盖';
    return Scaffold(
        body: Stack(children: [
      const ModalBarrier(dismissible: false, color: Colors.black26),
      AlertDialog(
        scrollable: true,
        icon: const Icon(Icons.privacy_tip_outlined),
        title: Text(control ? '允许远程操作键盘和鼠标' : '需要${access.label}权限'),
        content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(access.detail),
              const SizedBox(height: 12),
              Text('系统设置 → 隐私与安全 → $pane'),
              const SizedBox(height: 8),
              Text(split
                  ? '不要进入「无障碍」。在「系统与 App 保护覆盖」点「＋」，选择 PoolAIDesk，再选择允许控制的 App。'
                  : '在列表中允许 PoolAIDesk。返回后会自动检查。'),
              const SizedBox(height: 12),
              Text(
                  failed
                      ? '请按上方路径手动打开系统设置。'
                      : split
                          ? '返回后会自动检查。仅授权部分 App 时，其他窗口可能无法操作。'
                          : '已经开启？请确认授权的是当前应用，然后彻底退出并重新打开。',
                  style: Theme.of(context).textTheme.bodySmall),
            ]),
        actions: [
          TextButton(onPressed: _refresh, child: const Text('重新检查')),
          FilledButton(
              onPressed: asking ? null : _ask, child: const Text('前往授权'))
        ],
      ),
    ]));
  }
}

class DeskWorkspace extends StatefulWidget {
  final Widget account, directory, recent, favorites;
  final WidgetBuilder remoteBuilder;
  final ValueNotifier<bool> showRemoteId;
  final ValueChanged<int> onTab;
  const DeskWorkspace(
      {super.key,
      required this.account,
      required this.directory,
      required this.recent,
      required this.favorites,
      required this.remoteBuilder,
      required this.showRemoteId,
      required this.onTab});
  @override
  State<DeskWorkspace> createState() => _DeskWorkspaceState();
}

class _DeskWorkspaceState extends State<DeskWorkspace> {
  int tab = 0;
  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Material(
        color: Theme.of(context).scaffoldBackgroundColor,
        child: Padding(
            padding: const EdgeInsets.fromLTRB(18, 12, 18, 0),
            child: Column(children: [
              Align(alignment: Alignment.centerRight, child: widget.account),
              const SizedBox(height: 8),
              ValueListenableBuilder<bool>(
                  valueListenable: widget.showRemoteId,
                  builder: (context, open, _) => Column(children: [
                        Row(children: [
                          Expanded(
                              child: SingleChildScrollView(
                                  scrollDirection: Axis.horizontal,
                                  child: Row(children: [
                                    for (final (i, label)
                                        in const ['我的设备', '最近', '收藏'].indexed)
                                      Semantics(
                                          selected: tab == i,
                                          child: TextButton(
                                              style: TextButton.styleFrom(
                                                  foregroundColor: tab == i
                                                      ? scheme.primary
                                                      : scheme.onSurfaceVariant,
                                                  backgroundColor: tab == i
                                                      ? scheme.primary
                                                          .withOpacity(.1)
                                                      : null,
                                                  shape: RoundedRectangleBorder(
                                                      borderRadius:
                                                          BorderRadius.circular(
                                                              7))),
                                              onPressed: () {
                                                widget.showRemoteId.value =
                                                    false;
                                                if (tab == i) return;
                                                setState(() => tab = i);
                                                widget.onTab(i);
                                              },
                                              child: Text(label))),
                                  ]))),
                          IconButton.filled(
                              tooltip: open ? '收起连接面板' : '通过 ID 连接',
                              icon: Icon(open ? Icons.close : Icons.add),
                              onPressed: () =>
                                  widget.showRemoteId.value = !open),
                        ]),
                        if (open)
                          Align(
                              alignment: Alignment.centerRight,
                              child: ConstrainedBox(
                                  constraints: BoxConstraints(
                                      maxHeight:
                                          MediaQuery.sizeOf(context).height *
                                              .45),
                                  child: SingleChildScrollView(
                                      child: widget.remoteBuilder(context)))),
                      ])),
              const Divider(height: 24),
              Expanded(
                  child: [
                widget.directory,
                widget.recent,
                widget.favorites
              ][tab]),
            ])));
  }
}

({String title, String system, IconData icon}) deskDeviceLabel(
    Map<String, dynamic> device,
    {String? knownPlatform}) {
  final name = (device['name'] ?? '').toString().trim();
  final tag = RegExp(r'^PoolAIDesk\s*[·•-]\s*(.+)$', caseSensitive: false)
      .firstMatch(name)?.group(1);
  final platforms = [
    if (device['current'] == true) defaultTargetPlatform.name,
    device['platform'], tag, knownPlatform,
  ];
  var system = '系统待同步';
  var icon = Icons.devices_outlined;
  for (final raw in platforms.whereType<String>()) {
    final os = switch (raw.trim().toLowerCase()) {
      'windows' || 'win32' || 'win64' => ('Windows', Icons.window_outlined),
      'macos' || 'mac os' || 'mac os x' || 'darwin' => ('macOS', Icons.desktop_mac_outlined),
      'linux' => ('Linux', Icons.computer_outlined),
      'android' => ('Android', Icons.android),
      'ios' => ('iOS', Icons.phone_iphone),
      _ => null,
    };
    if (os != null) {
      (system, icon) = os;
      break;
    }
  }
  final generic = name.isEmpty || name == 'PoolAIDesk' || tag != null;
  return (title: generic ? system : name, system: system, icon: icon);
}

class DeskServicePrompt extends StatefulWidget {
  final Future<void> Function() onStart;
  final Widget account;
  const DeskServicePrompt(
      {super.key, required this.onStart, required this.account});

  @override
  State<DeskServicePrompt> createState() => _DeskServicePromptState();
}

class _DeskServicePromptState extends State<DeskServicePrompt> {
  bool starting = false;
  bool failed = false;

  Future<void> _start() async {
    if (starting) return;
    setState(() {
      starting = true;
      failed = false;
    });
    try {
      await widget.onStart().timeout(const Duration(seconds: 15));
    } catch (_) {
      if (mounted) failed = true;
    } finally {
      if (mounted) setState(() => starting = false);
    }
  }

  @override
  Widget build(BuildContext context) => Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(20),
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Icon(Icons.desktop_access_disabled_outlined,
                size: 36, color: Theme.of(context).colorScheme.primary),
            const SizedBox(height: 16),
            Text('本机远控服务已停止', style: Theme.of(context).textTheme.titleMedium),
            const SizedBox(height: 8),
            const Text('启动后，本机才能接收连接请求。', textAlign: TextAlign.center),
            const SizedBox(height: 16),
            FilledButton(
                onPressed: starting ? null : _start,
                child: Text(starting ? '正在启动…' : '启动服务')),
            if (failed) const Text('未能启动，请检查系统授权后重试。'),
            const SizedBox(height: 12),
            widget.account,
          ]),
        ),
      );
}

class DeskPresenceLabel extends StatelessWidget {
  final bool? online;
  const DeskPresenceLabel(this.online, {super.key});

  @override
  Widget build(BuildContext context) {
    final color = online == true
        ? Theme.of(context).colorScheme.primary
        : Theme.of(context).colorScheme.onSurfaceVariant;
    return Row(mainAxisSize: MainAxisSize.min, children: [
      Icon(online == null ? Icons.help_outline : Icons.circle,
          size: online == null ? 13 : 8, color: color),
      const SizedBox(width: 5),
      Text(online == null ? '状态未知' : online! ? '在线' : '离线',
          style: Theme.of(context).textTheme.labelMedium?.copyWith(color: color)),
    ]);
  }
}

class DeskDevices extends StatelessWidget {
  final List<Map<String, dynamic>>? devices;
  final Map<String, bool> presence;
  final bool busy, truncated;
  final String? error;
  final VoidCallback refresh;
  final ValueChanged<String> onConnect;
  const DeskDevices(
      {super.key,
      required this.devices,
      this.presence = const {},
      required this.busy,
      required this.truncated,
      this.error,
      required this.refresh,
      required this.onConnect});

  @override
  Widget build(BuildContext context) {
    final rows = devices ?? const [];
    final scheme = Theme.of(context).colorScheme;
    return Column(children: [
      Row(children: [
        Expanded(
            child: Text(truncated ? '最近授权的 64 台设备' : '同账号设备 · ${rows.length}',
                style: Theme.of(context).textTheme.labelLarge?.copyWith(color: scheme.onSurface))),
        IconButton(
            tooltip: '刷新设备',
            onPressed: busy ? null : refresh,
            icon: const Icon(Icons.refresh, size: 19))
      ]),
      Expanded(
          child: rows.isEmpty
              ? Center(
                  child: busy
                      ? const CircularProgressIndicator()
                      : Text(error ?? '暂无已登录的设备'))
              : ListView.separated(
                  itemCount: rows.length,
                  separatorBuilder: (_, __) => const SizedBox(height: 8),
                  itemBuilder: (context, index) {
                    final d = rows[index];
                    final current = d['current'] == true;
                    final id = (d['remote_id'] ?? '').toString().trim();
                    final label = deskDeviceLabel(d,
                        knownPlatform: d['knownPlatform'] as String?);
                    return Material(
                        color: scheme.surface,
                        shape: RoundedRectangleBorder(
                            borderRadius: BorderRadius.circular(10),
                            side: BorderSide(
                                color: Theme.of(context).dividerColor)),
                        child: Padding(
                            padding: const EdgeInsets.symmetric(
                                horizontal: 14, vertical: 13),
                            child: Row(children: [
                              Icon(label.icon, color: scheme.primary),
                              const SizedBox(width: 12),
                              Expanded(
                                  child: Column(
                                      crossAxisAlignment:
                                          CrossAxisAlignment.start,
                                      children: [
                                    Text(label.title,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                            fontWeight: FontWeight.w600)),
                                    DeskPresenceLabel(presence[id]),
                                    if (label.system == '系统待同步')
                                      Text('连接成功或对端重新授权后更新系统信息',
                                          style: Theme.of(context).textTheme.bodySmall),
                                    const SizedBox(height: 4),
                                    Text(
                                        [
                                          if (label.title != label.system)
                                            label.system,
                                          if (id.isNotEmpty) id,
                                          if (!current)
                                            deskDeviceAccess(d)
                                        ].join('  ·  '),
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: Theme.of(context)
                                            .textTheme
                                            .bodySmall),
                                  ])),
                              if (current)
                                const Text('本机')
                              else
                                TextButton(
                                    onPressed:
                                        id.isEmpty ? null : () => onConnect(id),
                                    child: const Text('连接')),
                            ])));
                  })),
    ]);
  }
}
