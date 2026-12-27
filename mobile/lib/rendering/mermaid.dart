import 'dart:async';
import 'dart:convert';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:webview_flutter/webview_flutter.dart';

import '../core/design/design.dart';
import 'rendering.dart' show CodeBlock;

class MermaidBlock extends StatefulWidget {
  const MermaidBlock(this.source, {super.key});
  final String source;
  @override
  State<MermaidBlock> createState() => _MermaidBlockState();
}

class _MermaidBlockState extends State<MermaidBlock> {
  static const _page = '''<!doctype html><html><head>
 <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; connect-src 'none'; base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'">
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <style>body{margin:0}svg{max-width:100%;height:auto}</style>
 </head><body></body></html>''';
  late Future<WebViewController> diagram;
  @override
  void initState() {
    super.initState();
    _update();
  }

  @override
  void didUpdateWidget(MermaidBlock oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.source != widget.source) _update();
  }

  void _update() {
    diagram = _render(widget.source).timeout(const Duration(seconds: 8));
  }

  Future<WebViewController> _render(String source) async {
    if (kIsWeb ||
        !{
          TargetPlatform.android,
          TargetPlatform.iOS,
        }.contains(defaultTargetPlatform) ||
        source.isEmpty ||
        source.length > 8192 ||
        source.split('\n').length > 256 ||
        RegExp(
          r'%%\{|^\s*---|^\s*(click|link|href|style|classDef)\b|[<>]\/?[a-z!]|(?:https?|data|javascript|file):|url\s*\(|@import',
          caseSensitive: false,
          multiLine: true,
        ).hasMatch(source.replaceAll('-->', ''))) {
      throw const FormatException();
    }
    final script = await rootBundle.loadString(
      'lib/rendering/assets/mermaid.min.js',
    );
    if (!mounted || source != widget.source) throw const FormatException();
    final controller = WebViewController();
    final loaded = Completer<void>();
    await controller.setNavigationDelegate(
      NavigationDelegate(
        onNavigationRequest: (request) =>
            !loaded.isCompleted && request.url == 'about:blank'
            ? NavigationDecision.navigate
            : NavigationDecision.prevent,
        onPageFinished: (_) {
          if (!loaded.isCompleted) loaded.complete();
        },
      ),
    );
    await controller.setJavaScriptMode(JavaScriptMode.unrestricted);
    await controller.loadHtmlString(_page);
    await loaded.future.timeout(const Duration(seconds: 3));
    if (!mounted || source != widget.source) throw const FormatException();
    // No untrusted markup in the document, no bridge to native methods.
    // CSP blocks page scripts and all subresources. Only native evaluation
    // injects the bundled library and a JSON-encoded string argument.
    await controller.runJavaScript('$script\n;void 0;');
    await controller.runJavaScript(
      '''
 window.done = 0;
 mermaid.initialize({startOnLoad:false,securityLevel:'strict',maxTextSize:8192,
 maxEdges:200,htmlLabels:false,flowchart:{htmlLabels:false},suppressErrorRendering:true});
 mermaid.render('diagram',SOURCE).then(({svg})=>{
 const doc=new DOMParser().parseFromString(svg,'image/svg+xml');
 const root=doc.documentElement;
 if(root.localName!=='svg')throw Error();
 root.querySelectorAll('script,foreignObject,a,image,iframe,object,embed').forEach(n=>n.remove());
 for(const n of [root,...root.querySelectorAll('*')]){
 for(const a of [...n.attributes]){
 if(/^on/i.test(a.name)||a.localName==='href')n.removeAttribute(a.name);
 }
 }
 document.body.replaceChildren(document.importNode(root,true));
 window.done=1;
 }).catch(()=>window.done=-1);
 void 0;
 '''
          .replaceFirst('SOURCE', jsonEncode(source)),
    );
    for (var i = 0; i < 40 && mounted && source == widget.source; i++) {
      final status = await controller.runJavaScriptReturningResult(
        'window.done',
      );
      if (status.toString() == '1') return controller;
      if (status.toString() == '-1') break;
      await Future<void>.delayed(const Duration(milliseconds: 50));
    }
    throw const FormatException();
  }

  @override
  Widget build(BuildContext context) => FutureBuilder<WebViewController>(
    future: diagram,
    builder: (context, snapshot) {
      if (snapshot.connectionState != ConnectionState.done) {
        return const Skeleton(height: 120);
      }
      if (!snapshot.hasData) {
        return CodeBlock(widget.source, language: 'mermaid');
      }
      return Semantics(
        image: true,
        label: widget.source,
        child: SizedBox(
          height: 320,
          child: IgnorePointer(
            child: WebViewWidget(controller: snapshot.requireData),
          ),
        ),
      );
    },
  );
}
