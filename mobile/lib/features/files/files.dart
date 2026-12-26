import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'package:flutter/material.dart';
import '../../contracts/api.dart';
import '../../core/design/design.dart';
import '../../rendering/rendering.dart';
import '../collaboration/work_data.dart';
import '../collaboration/work_ui.dart';

/// The host selects a destination or share sheet and uses client.download.
typedef FileExport =
    Future<void> Function(
      ApiClient client,
      String apiPath,
      String name, {
      required bool share,
    });

class FilesScreen extends StatelessWidget {
  const FilesScreen({super.key, required this.exportFile});
  final FileExport exportFile;
  @override
  Widget build(BuildContext context) => _Folder(exportFile: exportFile);
}

class _Folder extends StatelessWidget {
  const _Folder({
    this.origin,
    this.folder,
    this.title,
    required this.exportFile,
  });
  final ServerScope? origin;
  final String? folder, title;
  final FileExport exportFile;
  @override
  Widget build(BuildContext context) => WorkScope(
    titleKey: 'collaboration.nav.files',
    origin: origin,
    child: (repo, p) => _DirectoryList(
      repo: repo,
      folder: folder,
      title: title,
      exportFile: exportFile,
    ),
  );
}

class _DirectoryList extends StatefulWidget {
  const _DirectoryList({
    required this.repo,
    required this.folder,
    required this.title,
    required this.exportFile,
  });
  final WorkRepository repo;
  final String? folder, title;
  final FileExport exportFile;
  @override
  State<_DirectoryList> createState() => _DirectoryListState();
}

class _DirectoryListState extends State<_DirectoryList> {
  String query = '';
  String name(LibraryFile file) {
    final scope = file.str('scope');
    if (const {
      'personal',
      'workspace',
      'knowledge',
      'attachments',
      'conversations',
      'workflows',
      'pipelines',
    }.contains(scope)) {
      return AppStrings.of(
        context,
      ).t('files.rootName${scope[0].toUpperCase()}${scope.substring(1)}');
    }
    return file.name;
  }

  @override
  Widget build(BuildContext context) {
    final repo = widget.repo;
    final t = AppStrings.of(context).t;
    return WorkFeed<LibraryFile>(
      online: repo.online,
      load: (after) => repo.files(widget.folder, after),
      title: widget.title ?? t('collaboration.nav.files'),
      header: [
        WorkSearch(
          label: 'files.search',
          search: (v) => setState(() => query = v.toLowerCase()),
        ),
      ],
      visible: (file) => name(file).toLowerCase().contains(query),
      row: (file) => ListRow(
        title: name(file),
        leading: Icon(
          file.folder
              ? Icons.folder_outlined
              : Icons.insert_drive_file_outlined,
        ),
        subtitle: file.folder
            ? t('mobile.folder')
            : file.raw['size'] == null
            ? null
            : '${file.integer("size")} B',
        onTap: file.id.isEmpty
            ? null
            : () => openWorkPage<void>(
                context,
                file.folder
                    ? _Folder(
                        origin: repo.scope,
                        folder: file.id,
                        title: name(file),
                        exportFile: widget.exportFile,
                      )
                    : FileReader(
                        origin: repo.scope,
                        id: file.id,
                        name: file.name,
                        size: file.integer('size'),
                        mime: file.str('detected_type'),
                        exportFile: widget.exportFile,
                      ),
              ),
      ),
    );
  }
}

List<({String name, String id, bool attachment})> attachmentsIn(
  String text,
  ServerScope scope,
) {
  final pattern = RegExp(
    r'\[([^\]\n]*)\]\(/api/workspaces/' +
        RegExp.escape(scope.workspaceId) +
        r'/(?:collaboration-files/(\d+)|files/(\d+)/content)\)',
  );
  return [
    for (final m in pattern.allMatches(text))
      (name: m[1]!, id: m[2] ?? m[3]!, attachment: m[2] != null),
  ];
}

class FileReader extends StatelessWidget {
  const FileReader({
    super.key,
    required this.origin,
    required this.id,
    required this.name,
    this.size = 0,
    this.mime = '',
    this.attachment = false,
    required this.exportFile,
  });
  final ServerScope origin;
  final String id, name, mime;
  final int size;
  final bool attachment;
  final FileExport exportFile;
  @override
  Widget build(BuildContext context) => WorkScope(
    titleKey: 'collaboration.nav.files',
    origin: origin,
    child: (repo, p) => _Reader(repo: repo, file: this),
  );
}

enum _Mode { image, markdown, code, text, unsupported }

class _Reader extends StatefulWidget {
  const _Reader({required this.repo, required this.file});
  final WorkRepository repo;
  final FileReader file;
  @override
  State<_Reader> createState() => _ReaderState();
}

class _ReaderState extends State<_Reader> {
  static const limit = 32 * 1024 * 1024;
  String get path => widget.file.attachment
      ? '${widget.repo.base}/collaboration-files/${segment(widget.file.id)}'
      : '${widget.repo.base}/files/${segment(widget.file.id)}/content';
  String get extension => widget.file.name.split('.').last.toLowerCase();
  _Mode get mode {
    final mime = widget.file.mime.split(';').first;
    if ([
          'jpg',
          'jpeg',
          'webp',
          'png',
          'gif',
          'bmp',
          'avif',
        ].contains(extension) ||
        mime.startsWith('image/')) {
      return _Mode.image;
    }
    if (['md', 'markdown', 'mdown'].contains(extension) ||
        mime == 'text/markdown') {
      return _Mode.markdown;
    }
    if ([
          'dart',
          'rs',
          'js',
          'jsx',
          'ts',
          'tsx',
          'java',
          'py',
          'sh',
          'cs',
          'go',
          'sql',
          'css',
          'html',
          'xml',
          'json',
          'toml',
          'yaml',
          'yml',
          'cpp',
          'c',
          'h',
          'kt',
          'swift',
          'rb',
          'php',
          'vue',
          'lua',
          'ps1',
        ].contains(extension) ||
        mime == 'application/json') {
      return _Mode.code;
    }
    if ([
          'txt',
          'log',
          'csv',
          'tsv',
          'ini',
          'conf',
          'env',
          'rst',
        ].contains(extension) ||
        mime.startsWith('text/')) {
      return _Mode.text;
    }
    return _Mode.unsupported;
  }

  late Future<Uint8List?> preview;
  bool busy = false;
  @override
  void initState() {
    super.initState();
    preview = read();
  }

  @override
  void didUpdateWidget(_Reader old) {
    super.didUpdateWidget(old);
    if (old.repo.online != widget.repo.online) preview = read();
  }

  Future<Uint8List?> read() async {
    if (mode == _Mode.unsupported) return null;
    widget.repo.requireOnline();
    if (widget.file.size > limit) {
      throw const ApiException(ApiErrorKind.tooLarge);
    }
    final repo = widget.repo;
    final source = path;
    final temp = await Directory.systemTemp.createTemp('preview-');
    try {
      final file = File('${temp.path}/content');
      await repo.api.download(source, file.path);
      if (await file.length() > limit) {
        throw const ApiException(ApiErrorKind.tooLarge);
      }
      return await file.readAsBytes();
    } finally {
      await temp.delete(recursive: true);
    }
  }

  Future<void> save(bool share) async {
    if (busy || !widget.repo.online) return;
    setState(() => busy = true);
    try {
      await widget.file.exportFile(
        widget.repo.api,
        path,
        widget.file.name.split(RegExp(r'[/\\]')).last,
        share: share,
      );
    } catch (e) {
      if (mounted) Toast.show(context, errorLabel(context, e));
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final enabled = !busy && widget.repo.online;
    return FutureBuilder<Uint8List?>(
      future: preview,
      builder: (context, snapshot) {
        final bytes = snapshot.data;
        final unavailable = Text(t('mobile.previewUnavailable'));
        final children = <Widget>[
          Wrap(
            children: [
              TextButton(
                onPressed: enabled ? () => save(false) : null,
                child: Text(t('files.download')),
              ),
              TextButton(
                onPressed: enabled ? () => save(true) : null,
                child: Text(t('mobile.share')),
              ),
            ],
          ),
          if (busy)
            LinearProgressIndicator(semanticsLabel: t('mobile.submitting')),
        ];
        if (snapshot.connectionState != ConnectionState.done) {
          children.add(
            LinearProgressIndicator(semanticsLabel: t('mobile.preview')),
          );
        } else if (snapshot.hasError) {
          children.add(
            ErrorState(
              message: errorLabel(context, snapshot.error),
              onRetry: () => setState(() => preview = read()),
            ),
          );
        } else if (bytes == null) {
          children.add(unavailable);
        } else if (bytes.isEmpty) {
          children.add(EmptyState(title: t('mobile.empty')));
        } else if (mode == _Mode.image) {
          children.add(
            Image.memory(
              bytes,
              semanticLabel: widget.file.name,
              cacheWidth: 1440,
              fit: BoxFit.contain,
              errorBuilder: (_, _, _) => unavailable,
            ),
          );
        } else {
          final text = utf8.decode(bytes, allowMalformed: true);
          final blocks = readingBlocks(
            text,
            limit: mode == _Mode.markdown ? 131072 : 32768,
          ).toList();
          return WorkPage(
            title: widget.file.name,
            offline: !widget.repo.online,
            count: blocks.length,
            row: (_, i) => mode == _Mode.code
                ? CodeBlock(blocks[i], language: extension)
                : mode == _Mode.markdown
                ? ChatMarkdown(blocks[i])
                : SelectableText(blocks[i]),
            children: children,
          );
        }
        return WorkPage(
          title: widget.file.name,
          offline: !widget.repo.online && !showsOfflineError(snapshot.error),
          children: children,
        );
      },
    );
  }
}
