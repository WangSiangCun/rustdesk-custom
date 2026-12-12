import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../common.dart';

/// PoolAI browser approval uses an independent device session, not the
/// RustDesk account token. Local close discards unredeemed approval entirely.
class PoolAIDeskAccount extends StatefulWidget {
  const PoolAIDeskAccount({super.key});

  @override
  State<PoolAIDeskAccount> createState() => _PoolAIDeskAccountState();
}

class _PoolAIDeskAccountState extends State<PoolAIDeskAccount> {
  String? _account;
  String? _publicKey;
  bool _busy = false;
  bool _error = false;
  bool _pending = false;
  bool _incoming = false;

  @override
  void initState() {
    super.initState();
    unawaited(_command('current'));
  }

  @override
  void dispose() {
    if (_pending || _busy) {
      unawaited(bind.mainGetCommon(key: 'poolai-desk:cancel').then<void>(
          (_) {}, onError: (Object _) {}));
    }
    super.dispose();
  }

  Future<Map<String, dynamic>> _call(String command) async {
    final raw = await bind.mainGetCommon(key: 'poolai-desk:$command');
    return jsonDecode(raw) as Map<String, dynamic>;
  }

  Future<void> _command(String command) async {
    if (!mounted) return;
    if (_busy) return;
    setState(() { _busy = true; _error = false; });
    try {
      var result = await _call(command);
      if (result['state'] == 'approval') {
        if (!mounted) { await _call('cancel'); return; }
        final approval = result['approval'] as Map<String, dynamic>;
        final url = Uri.parse(approval['authorization_url'] as String);
        if (url.scheme != 'https' || url.host != 'poolai.chat' ||
            url.port != 443 || url.userInfo.isNotEmpty || url.path != '/desk/authorize') {
          throw const FormatException('Unexpected authorization origin');
        }
        setState(() { _pending = true; _publicKey = approval['public_key'] as String; });
        if (!await launchUrl(url, mode: LaunchMode.externalApplication)) {
          throw const FormatException('Browser launch failed');
        }
        for (var attempt = 0; attempt < 80; attempt++) {
          await Future<void>.delayed(const Duration(seconds: 2));
          if (!mounted) return;
          result = await _call('poll');
          if (result['state'] != 'pending') break;
        }
      }
      if (!mounted) return;
      if (result['state'] == 'signed_in') {
        final status = result['status'] as Map<String, dynamic>;
        setState(() {
          _account = status['account_name'] as String;
          _incoming = status['incoming'] == true;
        });
      } else if (result['state'] == 'signed_out') {
        setState(() { _account = null; _incoming = false; });
      } else {
        setState(() { _error = true; });
      }
    } catch (_) {
      if (mounted) setState(() { _error = true; });
    } finally {
      if (_pending) {
        try { await _call('cancel'); } catch (_) {}
      }
      if (mounted) setState(() { _pending = false; _publicKey = null; _busy = false; });
    }
  }

  @override
  Widget build(BuildContext context) {
    final account = _account;
    final publicKey = _publicKey;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (account != null) SelectableText(account),
        if (publicKey != null) SelectableText(publicKey),
        if (account != null) SwitchListTile.adaptive(
          contentPadding: EdgeInsets.zero,
          value: _incoming,
          title: Text(translate('Allow devices on my PoolAI account to connect without a password')),
          subtitle: Text(translate('Only this device accepts account connections. Local 2FA and permissions still apply.')),
          onChanged: _busy ? null : (enabled) {
            if (!enabled) setState(() { _incoming = false; });
            unawaited(_command(enabled ? 'enable-incoming' : 'disable-incoming'));
          },
        ),
        if (_busy) const LinearProgressIndicator(),
        if (_error) Text(translate('Failed'),
            style: TextStyle(color: Theme.of(context).colorScheme.error)),
        OutlinedButton(
          onPressed: _busy ? null : () => _command(account == null ? 'begin' : 'logout'),
          child: Text('PoolAI · ${translate(account == null ? 'Login' : 'Logout')}'),
        ),
      ],
    );
  }
}


