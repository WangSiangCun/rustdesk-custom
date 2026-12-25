import 'package:flutter/material.dart';

// Keep the list inside the settings overlay. A Navigator popup can otherwise
// outlive its parent dialog or lose pointer events to a different overlay.
class PoolRelayPicker extends StatefulWidget {
  const PoolRelayPicker(
      {super.key,
      required this.value,
      required this.nodes,
      required this.onSelect,
      this.enabled = true,
      this.immediate = false});
  final String value;
  final Map<String, String> Function() nodes;
  final Future<bool> Function(String) onSelect;
  final bool enabled;
  final bool immediate;

  @override
  State<PoolRelayPicker> createState() => _PoolRelayPickerState();
}

class _PoolRelayPickerState extends State<PoolRelayPicker> {
  bool expanded = false;
  bool saving = false;
  String message = '';

  Future<void> select(String address) async {
    if (!widget.enabled || saving) return;
    setState(() {
      saving = true;
      message = '';
    });
    var success = false;
    try {
      if (address.isNotEmpty && !widget.nodes().containsKey(address)) {
        message = '该线路已下线，请重新选择。';
      } else {
        success = await widget.onSelect(address);
        if (!success) message = '线路未保存，请检查本机服务后重试。';
      }
    } catch (_) {
      message = '保存失败，请重新选择。';
    } finally {
      if (mounted) {
        setState(() {
          saving = false;
          expanded = !success;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final entries = {'': '自动选择', ...widget.nodes()};
    final enabled = widget.enabled && !saving;
    return Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          OutlinedButton(
              onPressed: !enabled
                  ? null
                  : () => setState(() {
                        expanded = !expanded;
                        message = '';
                      }),
              child: Row(children: [
                Expanded(
                    child: Text(
                        '中继线路：${entries[widget.value] ?? "原线路已下线，当前自动选择"}')),
                Icon(expanded ? Icons.expand_less : Icons.expand_more)
              ])),
          if (expanded)
            for (final entry in entries.entries)
              TextButton(
                  key: ValueKey('relay:${entry.key}'),
                  onPressed: enabled ? () => select(entry.key) : null,
                  child: Row(children: [
                    Icon(widget.value == entry.key
                        ? Icons.radio_button_checked
                        : Icons.radio_button_off),
                    const SizedBox(width: 8),
                    Expanded(child: Text(entry.value))
                  ])),
          if (saving) const LinearProgressIndicator(),
          if (message.isNotEmpty)
            Text(message,
                style: TextStyle(color: Theme.of(context).colorScheme.error)),
          Text(widget.immediate
              ? '选择后立即保存。仅本机被控时生效，已有连接不切换。'
              : '点击确定后保存。仅本机被控时生效，已有连接不切换。'),
          const Text(
              '例如：用 Mac 控制 Windows，请在 Windows 上选线路。自动模式每次新连接测速，直连不经过中继。'),
        ]);
  }
}
