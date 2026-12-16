import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_hbb/common/widgets/poolai_workspace.dart';

void main() {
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
            request: (a) async {
              calls.add(a);
            },
            child: const Text('home'))));
    expect(find.text('需要屏幕录制权限'), findsOneWidget);
    await t.tap(find.text('前往授权'));
    await t.pump();
    missing = DeskAccess.accessibility;
    await t.pump(const Duration(seconds: 2));
    expect(find.text('需要辅助功能权限'), findsOneWidget);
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
}
