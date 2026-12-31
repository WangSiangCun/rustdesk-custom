import 'package:flutter_hbb/models/stream_profile.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/material.dart';
import 'package:flutter_hbb/common/widgets/stream_controls.dart';

void main() {
  test('full defaults, independent saved overrides and transport bounds', () {
    expect(streamValues('custom', '', null, null), (fps: 120, bitrate: 2000));
    expect(streamValues('custom', 'weak', 75, 155), (fps: 75, bitrate: 155));
    expect(streamValues('custom', '', 0, 2001), (fps: 120, bitrate: 2000));
    expect(streamValues('custom', '', 120, 2000, maxFps: 30, maxBitrate: 100),
        (fps: 30, bitrate: 100));
    for (final mode
        in StreamProfile.values.where((m) => m != StreamProfile.custom)) {
      expect(streamValues(mode.quality, mode.name, null, null),
          (fps: 120, bitrate: mode.bitrate));
    }
  });

  testWidgets('sliders are visible immediately; manual edits replace presets',
      (tester) async {
    final writes = <StreamValues>[];
    await tester.pumpWidget(MaterialApp(
        home: Scaffold(
            body: SizedBox(
                width: 330,
                child: StreamControls(
                    initial: (fps: 120, bitrate: 2000),
                    label: (key) => key,
                    onCommit: writes.add)))));
    expect(find.byType(Slider), findsNWidgets(2));
    expect(find.text('120 FPS'), findsOneWidget);
    expect(find.text('2000%'), findsOneWidget);
    expect(writes, isEmpty);
    await tester.tap(find.text('Smooth mode'));
    await tester.pumpAndSettle();
    expect(writes.single, (fps: 120, bitrate: 50));
    await tester.tap(find.byKey(const ValueKey('FPS')));
    await tester.pumpAndSettle();
    final fps = writes.last.fps;
    expect(fps, inInclusiveRange(5, 115));
    expect(writes.last.bitrate, 50);
    expect(find.textContaining('Custom'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('Bitrate')));
    await tester.pumpAndSettle();
    expect(writes.last.fps, fps);
    expect(writes.last.bitrate, greaterThan(50));
    await tester.tap(find.text('Quality first'));
    await tester.pumpAndSettle();
    expect(writes.last, (fps: 120, bitrate: 2000));
    expect(writes, hasLength(4));
  });

  testWidgets('restricted sessions still expose both bounded sliders',
      (tester) async {
    final writes = <StreamValues>[];
    await tester.pumpWidget(MaterialApp(
        home: Scaffold(
            body: SizedBox(
                width: 280,
                child: StreamControls(
                    initial: (fps: 30, bitrate: 100),
                    maxFps: 30,
                    maxBitrate: 100,
                    label: (key) => key,
                    onCommit: writes.add)))));
    expect(tester.widget<Slider>(find.byKey(const ValueKey('FPS'))).max, 30);
    expect(
        tester.widget<Slider>(find.byKey(const ValueKey('Bitrate'))).max, 100);
    expect(find.text('Quality first'), findsNothing);
    await tester.tap(find.text('Weak network'));
    await tester.pumpAndSettle();
    expect(writes.single, (fps: 30, bitrate: 10));
  });

  test('profiles preserve wire quality and persist across reconnect', () {
    for (final profile in StreamProfile.values) {
      expect(
          StreamProfile.restore(profile.quality, profile.name, true), profile);
    }
    expect(StreamProfile.restore('low', 'ultra', false), StreamProfile.smooth);
    expect(StreamProfile.restore('low', 'weak', false), StreamProfile.weak);
    expect(
        StreamProfile.restore('balanced', 'ultra', true), StreamProfile.smart);
    expect(StreamProfile.restore('low', '', true), StreamProfile.smooth);
    expect(StreamProfile.restore('', '', true), StreamProfile.smart);
  });
  test('per-display samples distinguish idle, zero backlog and missing data',
      () {
    final stats = StreamStats.parse(
        '{"transport":"TCP","direct":false,"limit":60,"displays":{"0":[3,7150],"1":[0,0]}}')!;
    expect(stats.direct, isFalse);
    expect(stats.transport, 'TCP');
    expect(stats.limit, 60);
    expect(stats.sample(0), (queued: 3, decodeMs: 7.15));
    expect(stats.sample(1), (queued: 0, decodeMs: null));
    expect(stats.sample(2), isNull);
  });
  test('missing, malformed and legacy events do not invent counters', () {
    for (final raw in [null, '', '{', '[]', '{}', 'null', 'true', 1]) {
      expect(StreamStats.parse(raw), isNull);
    }
    final stats = StreamStats.parse(
        '{"transport":"UDP","direct":true,"displays":{"0":[-1,0],"1":[1],"2":null,"3":[1,"bad"]}}')!;
    expect(stats.limit, isNull);
    for (var i = 0; i < 4; i++) {
      expect(stats.sample(i), isNull);
    }
  });
}
