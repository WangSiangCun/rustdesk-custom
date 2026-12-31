import 'package:flutter/material.dart';
import 'package:flutter_hbb/models/stream_profile.dart';

/// A preset is a one-time fill, never a second source of settings.
class StreamControls extends StatefulWidget {
  const StreamControls(
      {super.key,
      required this.initial,
      required this.label,
      required this.onCommit,
      this.maxFps = 120,
      this.maxBitrate = 2000});
  final StreamValues initial;
  final String Function(String) label;
  final ValueChanged<StreamValues> onCommit;
  final int maxFps, maxBitrate;

  @override
  State<StreamControls> createState() => _StreamControlsState();
}

class _StreamControlsState extends State<StreamControls> {
  late StreamValues values = widget.initial;

  void choose(StreamValues next) {
    setState(() => values = next);
    widget.onCommit(next);
  }

  @override
  Widget build(BuildContext context) {
    final tr = widget.label;
    final presets = {
      for (final mode in StreamProfile.values)
        if (mode != StreamProfile.custom && mode.bitrate <= widget.maxBitrate)
          mode: (fps: widget.maxFps, bitrate: mode.bitrate),
    };
    Widget control(String label, int value, int min, int max, String unit,
        StreamValues Function(int) update) {
      return Column(mainAxisSize: MainAxisSize.min, children: [
        Row(children: [
          Expanded(child: Text(tr(label))),
          Text('$value$unit',
              style: const TextStyle(fontWeight: FontWeight.w600)),
        ]),
        Slider(
          key: ValueKey(label),
          value: value.toDouble(),
          min: min.toDouble(),
          max: max.toDouble(),
          divisions: (max - min) ~/ 5,
          semanticFormatterCallback: (v) => '${v.round()}$unit',
          onChanged: (v) => setState(() => values = update(v.round())),
          onChangeEnd: (v) => choose(update(v.round())),
        ),
      ]);
    }

    return Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          control('FPS', values.fps, 5, widget.maxFps, ' FPS',
              (v) => (fps: v, bitrate: values.bitrate)),
          control('Bitrate', values.bitrate, 10, widget.maxBitrate, '%',
              (v) => (fps: values.fps, bitrate: v)),
          const Divider(),
          Text(presets.containsValue(values)
              ? tr('Performance mode')
              : '${tr('Performance mode')} · ${tr('Custom')}'),
          Wrap(spacing: 8, children: [
            for (final entry in presets.entries)
              ChoiceChip(
                  label: Text(tr(entry.key.label)),
                  selected: values == entry.value,
                  onSelected: (_) => choose(entry.value)),
          ]),
        ]);
  }
}
