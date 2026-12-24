import 'package:flutter_hbb/models/frame_interpolation.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('original callbacks and generated submissions are not combined', () {
    final stats = FrameInterpolationStats.parse(
        '{"enabled":true,"real":29.5,"generated":28,"work_ms":3.25,"state":"Motion-compensated interpolation"}')!;
    expect(stats.enabled, isTrue);
    expect(stats.real, 29.5);
    expect(stats.generated, 28);
    expect(stats.workMs, 3.25);
    final stopped = FrameInterpolationStats.parse(
        '{"enabled":false,"real":0,"generated":0,"work_ms":8.2,"state":"Interpolation stopped: processing budget"}')!;
    expect(stopped.enabled, isFalse);
    expect(stopped.generated, 0);
  });

  test('missing, legacy, malformed and negative statistics remain unknown', () {
    for (final value in [null, '', '{}', '[]', 'null', 1,
      '{"enabled":true,"real":-1,"generated":60,"work_ms":3,"state":"x"}',
      '{"enabled":true,"real":60,"generated":"60","work_ms":3,"state":"x"}',
      '{"enabled":true,"real":60,"generated":60,"work_ms":1e999,"state":"x"}']) {
      expect(FrameInterpolationStats.parse(value), isNull);
    }
  });
}
