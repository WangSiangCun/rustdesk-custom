import 'dart:io';
import 'dart:convert';
import 'package:flutter_hbb/common/widgets/poolai_update.dart';
void main(List<String> args) {
 final previous=args.first;
 final release=jsonDecode(File(args.last).readAsStringSync());
 final catalog={'schema_version':1,'releases':[release]};
 for(final channel in ['preview','stable']) for(final platform in ['windows','macos','android']) {
  final build={'version':previous,'channel':channel,'platform':platform,'arch':platform=='windows'?'x86_64':'aarch64'};
  final pkg=DeskPackage.select(build,catalog);
  if(pkg==null) {stderr.writeln('$channel UPGRADE_MISSING $platform');exit(1);}
  assert(pkg.version==release['version'] && pkg.tag==release['id'] && !pkg.preview);
  assert(DeskPackage.select({...build,'version':release['version']},catalog)==null);
  print('$channel UPGRADE_OK $platform');
 }
}
