import 'dart:convert';

class FrameInterpolationStats {
  final bool enabled;
  final double real;
  final double generated;
  final double workMs;
  final String state;

  const FrameInterpolationStats(
      this.enabled, this.real, this.generated, this.workMs, this.state);

  static FrameInterpolationStats? parse(dynamic value) {
    if (value is! String || value.isEmpty) return null;
    try {
      final data = jsonDecode(value);
      if (data is! Map<String, dynamic> || data['enabled'] is! bool ||
          data['state'] is! String) return null;
      final numbers = [data['real'], data['generated'], data['work_ms']];
      if (numbers.any((v) => v is! num || !v.isFinite || v < 0)) return null;
      return FrameInterpolationStats(data['enabled'],
          (data['real'] as num).toDouble(), (data['generated'] as num).toDouble(),
          (data['work_ms'] as num).toDouble(), data['state']);
    } catch (_) {
      return null;
    }
  }
}
