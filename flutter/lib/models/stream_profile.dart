import 'dart:convert';

const streamProfileKey = 'poolai-stream-profile';

typedef StreamValues = ({int fps, int bitrate});

StreamValues streamValues(String quality, String saved, int? fps, int? bitrate,
    {int maxFps = 120, int maxBitrate = 2000}) {
  if (quality != 'custom' && quality.isNotEmpty) {
    final mode = StreamProfile.restore(quality, saved, maxFps == 120);
    return (fps: maxFps, bitrate: mode.bitrate.clamp(10, maxBitrate).toInt());
  }
  return (
    fps: fps != null && fps >= 5 && fps <= maxFps ? fps : maxFps,
    bitrate: bitrate != null && bitrate >= 10 && bitrate <= maxBitrate
        ? bitrate
        : maxBitrate,
  );
}

// Keep the wire quality compatible with peers without performance profiles.
enum StreamProfile {
  smart('balanced', 'Smart mode', 100),
  smooth('low', 'Smooth mode', 50),
  ultra('low', 'Ultra smooth', 30),
  detail('best', 'Quality first', 2000),
  weak('low', 'Weak network', 10),
  custom('custom', 'Custom', 2000);

  const StreamProfile(this.quality, this.label, this.bitrate);
  final int bitrate;
  final String quality;
  final String label;

  static StreamProfile restore(String quality, String saved, bool highRate) {
    if (quality == 'low') {
      if (saved == weak.name) return weak;
      if (saved == ultra.name && highRate) return ultra;
      return smooth;
    }
    if (quality == 'best') return detail;
    if (quality == 'custom') return custom;
    return smart;
  }
}

class StreamStats {
  final bool direct;
  final String transport;
  final int? limit;
  final Map<String, dynamic> displays;
  StreamStats._(this.direct, this.transport, this.limit, this.displays);

  static StreamStats? parse(Object? raw) {
    if (raw is! String || raw.isEmpty) return null;
    try {
      final data = jsonDecode(raw);
      if (data is! Map ||
          data['direct'] is! bool ||
          data['transport'] is! String ||
          data['displays'] is! Map<String, dynamic>) return null;
      final cap = data['limit'];
      return StreamStats._(data['direct'], data['transport'],
          cap is int && cap > 0 ? cap : null, data['displays']);
    } on FormatException {
      return null;
    }
  }

  // The server can report a subset of displays. Never ascribe one monitor's
  // decode sample to another, or turn an idle interval into a 0 ms measurement.
  ({int queued, double? decodeMs})? sample(int display) {
    final v = displays['$display'];
    if (v is! List || v.length != 2) return null;
    final depth = v[0], micros = v[1];
    if (depth is! int || depth < 0 || micros is! int || micros < 0) return null;
    return (queued: depth, decodeMs: micros == 0 ? null : micros / 1000);
  }
}
