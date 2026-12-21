import 'package:flutter_hbb/models/stream_profile.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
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
