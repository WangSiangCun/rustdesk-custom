import 'dart:async';
import 'package:flutter/foundation.dart'
    show debugDefaultTargetPlatformOverride;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_hbb/common/widgets/poolai_workspace.dart';
import 'package:flutter_hbb/common/widgets/poolai_presence.dart';

void main() {
  testWidgets('presence matches the signed-in directory and expires on failure', (t) async {
    final queries = <List<String>>[];
    final p = DeskPresence((ids) async { queries.add(ids); });
    const devices = [{'remote_id': '123'}, {'remote_id': '456'}];
    p.follow('first', devices);
    expect(queries.single, ['123', '456']);
    expect(p.value, isEmpty);
    p.receive({'onlines': '123', 'offlines': ''});
    p.receive({'onlines': '123,456', 'offlines': '456'});
    expect(p.value, isEmpty);
    p.receive({'onlines': '456', 'offlines': '123'});
    expect(p.value, {'123': false, '456': true});
    await t.pump(const Duration(seconds: 15));
    expect(queries.length, 2);
    await t.pump(const Duration(seconds: 10));
    expect(p.value, isEmpty);
    p.receive({'onlines': '456', 'offlines': '123'});
    expect(p.value, isEmpty);
    p.pause(true);
    await t.pump(const Duration(seconds: 35));
    expect(queries.length, 2);
    p.pause(false);
    p.receive({'onlines': '123', 'offlines': '456'});
    expect(p.value['123'], isTrue);
    p.follow(null, null);
    expect(p.value, isEmpty);
    p.follow('second', const [{'remote_id': '789'}]);
    p.receive({'onlines': '456', 'offlines': '123'});
    expect(p.value, isEmpty);
    p.dispose();
  });
  testWidgets('device card shows presence independently of authorization', (t) async {
    for (final state in <bool?, String>{true:'在线',false:'离线',null:'状态未知'}.entries) {
      await t.pumpWidget(MaterialApp(home: Scaffold(body: DeskDevices(
        devices: const [{'remote_id':'123', 'name':'Test', 'platform':'Windows', 'incoming':true}],
        presence: {if(state.key != null) '123':state.key!},
        busy:false, truncated:false, refresh:(){}, onConnect:(_){},
      ))));
      expect(find.text(state.value), findsOneWidget);
      expect(find.text('连接'), findsOneWidget);
      expect(find.textContaining('同账号验证后免确认'), findsOneWidget);
    }
  });
  testWidgets('Granted at startup, permission revoked and restored on resume',
      (t) async {
    DeskAccess? missing;
    var requests = 0;
    await t.pumpWidget(MaterialApp(
        home: DeskAccessGate(
            check: () => missing,
            request: (_) async {
              requests++;
            },
            child: const Text('home'))));
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.text('home'), findsOneWidget);
    Future<void> resume() async {
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
    }

    missing = DeskAccess.screen;
    await resume();
    expect(find.text('home'), findsNothing);
    expect(find.byType(AlertDialog), findsOneWidget);
    missing = null;
    await resume();
    expect(find.text('home'), findsOneWidget);
    expect(requests, 0);
  });
  testWidgets('Late grants, sequential permissions and stale configure click',
      (t) async {
    DeskAccess? missing = DeskAccess.screen;
    final calls = <DeskAccess>[];
    await t.pumpWidget(MaterialApp(
        home: DeskAccessGate(
            check: () => missing,
            controlPane: deskControlPane(27, 3),
            request: (a) async {
              calls.add(a);
            },
            child: const Text('home'))));
    expect(find.text('需要屏幕录制权限'), findsOneWidget);
    await t.tap(find.text('前往授权'));
    await t.pump();
    missing = DeskAccess.accessibility;
    await t.pump(const Duration(seconds: 2));
    expect(find.text('允许远程操作键盘和鼠标'), findsOneWidget);
    expect(find.text('系统设置 → 隐私与安全 → 系统与 App 保护覆盖'), findsOneWidget);
    expect(deskControlPane(27, 2), '设备控制和数据访问');
    expect(deskControlPane(26, 5), '辅助功能');
    missing = DeskAccess.input;
    await t.tap(find.text('重新检查'));
    await t.pump();
    expect(find.text('需要输入监控权限'), findsOneWidget);
    missing = null;
    await t.tap(find.text('前往授权'));
    await t.pump();
    expect(calls, [DeskAccess.screen]);
    expect(find.text('home'), findsOneWidget);
  });
  testWidgets(
      'Three tabs, remote ID panel, self exclusion and device selection',
      (t) async {
    final open = ValueNotifier(false);
    addTearDown(open.dispose);
    String? target;
    await t.pumpWidget(MaterialApp(
        home: Scaffold(
            body: SizedBox(
                width: 355,
                height: 450,
                child: DeskWorkspace(
                    account: const Text('account'),
                    directory: DeskDevices(
                        devices: const [
                          {
                            'name': 'local',
                            'current': true,
                            'remote_id': '123'
                          },
                          {
                            'name': 'other',
                            'incoming': true,
                            'remote_id': '456'
                          }
                        ],
                        busy: false,
                        truncated: false,
                        refresh: () {},
                        onConnect: (id) => target = id),
                    recent: const Text('recent'),
                    favorites: const Text('starred'),
                    showRemoteId: open,
                    remoteBuilder: (_) => const TextField(),
                    onTab: (_) {})))));
    expect(find.text('本机'), findsOneWidget);
    expect(find.byType(TextField), findsNothing);
    await t.tap(find.text('连接'));
    expect(target, '456');
    await t.tap(find.text('最近'));
    await t.pump();
    expect(find.text('recent'), findsOneWidget);
    await t.tap(find.text('收藏'));
    await t.pump();
    expect(find.text('starred'), findsOneWidget);
    await t.tap(find.byIcon(Icons.add));
    await t.pump();
    expect(find.byType(TextField), findsOneWidget);
    await t.tap(find.text('我的设备'));
    await t.pump();
    expect(find.byType(TextField), findsNothing);
    expect(find.text('local'), findsOneWidget);
  });
  testWidgets(
      'Device platforms stay distinct after refresh, without guessing old peers',
      (t) async {
    Future<void> show(String peerName) => t.pumpWidget(MaterialApp(
        home: Scaffold(
            body: SizedBox(
                width: 355,
                child: DeskDevices(
                  devices: [
                    {'name': 'PoolAIDesk', 'current': true, 'remote_id': '123'},
                    {'name': peerName, 'remote_id': '456'},
                    {
                      'name': 'office',
                      'remote_id': '789',
                      'platform': 'windows'
                    },
                  ],
                  busy: false,
                  truncated: false,
                  refresh: () {},
                  onConnect: (_) {},
                )))));
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    try {
      expect(deskDeviceLabel({'name': 'PoolAIDesk', 'platform': 'win32'}).system, 'Windows');
      expect(deskDeviceLabel({'name': 'PoolAIDesk'}, knownPlatform: 'Windows').system, 'Windows');
      await show('PoolAIDesk');
      expect(find.textContaining('macOS'), findsOneWidget);
      expect(find.textContaining('系统待同步'), findsOneWidget);
      expect(find.textContaining('Windows'), findsOneWidget);
      expect(find.textContaining('office'), findsOneWidget);
      for (final os in ['Linux', 'Android', 'iOS', 'Windows']) {
        await show('PoolAIDesk · $os');
        expect(find.textContaining('系统待同步'), findsNothing);
        expect(find.textContaining(os),
            os == 'Windows' ? findsNWidgets(2) : findsOneWidget);
        expect(find.text('连接'), findsNWidgets(2));
      }
    } finally {
      debugDefaultTargetPlatformOverride = null;
    }
  });
  testWidgets(
      'Directory distinguishes opt-in from manual acceptance after refresh',
      (t) async {
    Future<void> show(bool enabled) => t.pumpWidget(MaterialApp(
            home: Scaffold(
                body: DeskDevices(
          devices: [
            {'name': 'Office', 'remote_id': '456', 'incoming': enabled}
          ],
          busy: false,
          truncated: false,
          refresh: () {},
          onConnect: (_) {},
        ))));
    await show(false);
    expect(find.textContaining('需对方接受'), findsOneWidget);
    await show(true);
    expect(find.textContaining('同账号验证后免确认'), findsOneWidget);
    expect(find.textContaining('需对方接受'), findsNothing);
    await show(false);
    expect(find.textContaining('同账号验证后免确认'), findsNothing);
    expect(find.textContaining('需对方接受'), findsOneWidget);
  });
  testWidgets(
      'Stopped receiver keeps account controls and permits one explicit retry',
      (t) async {
    var attempts = 0;
    final first = Completer<void>();
    await t.pumpWidget(MaterialApp(
        home: Scaffold(
            body: DeskServicePrompt(
      account: const Text('管理账号'),
      onStart: () async {
        if (++attempts == 1) await first.future;
      },
    ))));
    expect(attempts, 0);
    expect(find.text('管理账号'), findsOneWidget);
    await t.tap(find.text('启动服务'));
    await t.pump();
    await t.tap(find.byType(FilledButton));
    expect(attempts, 1);
    first.completeError(StateError('denied'));
    await t.pumpAndSettle();
    expect(find.textContaining('未能启动'), findsOneWidget);
    await t.tap(find.text('启动服务'));
    await t.pumpAndSettle();
    expect(attempts, 2);
    expect(find.textContaining('未能启动'), findsNothing);
  });
}
