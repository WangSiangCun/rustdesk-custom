import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_hbb/common/widgets/pool_relay_picker.dart';

void main() {
  testWidgets('inline selection survives rebuild and supports dynamic routes',
      (t) async {
    var current = '';
    final nodes = {'tokyo': '东京一线', 'sh': '上海一线', 'us': '美国一线'};
    await t.pumpWidget(MaterialApp(
        home: Scaffold(
            body: StatefulBuilder(
                builder: (_, update) => PoolRelayPicker(
                    value: current,
                    nodes: () => nodes,
                    immediate: true,
                    onSelect: (v) async {
                      update(() => current = v);
                      return true;
                    })))));
    for (final key in ['sh', 'us', 'tokyo', '']) {
      await t.tap(find.byType(OutlinedButton));
      await t.pumpAndSettle();
      await t.tap(find.byKey(ValueKey('relay:$key')));
      await t.pumpAndSettle();
      expect(current, key);
      expect(find.text('中继线路：${nodes[key] ?? "自动选择"}'), findsOneWidget);
    }
    nodes['new'] = '上海二线';
    await t.tap(find.byType(OutlinedButton));
    await t.pumpAndSettle();
    nodes.remove('new');
    await t.tap(find.text('上海二线'));
    await t.pumpAndSettle();
    expect(current, '');
    expect(find.textContaining('该线路已下线'), findsOneWidget);
  });
  testWidgets('reject duplicate taps and keep list open after failed readback',
      (t) async {
    final pending = Completer<bool>();
    var writes = 0;
    await t.pumpWidget(MaterialApp(
        home: Scaffold(
            body: PoolRelayPicker(
                value: 'gone',
                nodes: () => {'a': '东京一线'},
                onSelect: (_) {
                  writes++;
                  return pending.future;
                }))));
    expect(find.textContaining('原线路已下线'), findsOneWidget);
    await t.tap(find.byType(OutlinedButton));
    await t.pumpAndSettle();
    await t.tap(find.text('东京一线'));
    await t.pump();
    await t.tap(find.text('东京一线'));
    expect(writes, 1);
    pending.complete(false);
    await t.pumpAndSettle();
    expect(find.textContaining('线路未保存'), findsOneWidget);
    expect(find.text('自动选择'), findsOneWidget);
  });
  testWidgets('settings overlay keeps the selection inside the dialog',
      (t) async {
    var value = '';
    await t.pumpWidget(const MaterialApp(home: Scaffold(body: Text('网络'))));
    final overlay = Overlay.of(t.element(find.text('网络')));
    final entry = OverlayEntry(
        builder: (_) => StatefulBuilder(
            builder: (_, update) => AlertDialog(
                  scrollable: true,
                  content: PoolRelayPicker(
                      value: value,
                      nodes: () => {'sh': '上海一线'},
                      onSelect: (v) async {
                        update(() => value = v);
                        return true;
                      }),
                )));
    overlay.insert(entry);
    await t.pumpAndSettle();
    await t.tap(find.byType(OutlinedButton));
    await t.pumpAndSettle();
    await t.tap(find.text('上海一线'));
    await t.pumpAndSettle();
    expect(find.text('中继线路：上海一线'), findsOneWidget);
    expect(find.byType(AlertDialog), findsOneWidget);
    entry.remove();
    await t.pumpAndSettle();
  });
}
