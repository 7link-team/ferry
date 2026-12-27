import 'package:flutter/material.dart';
import '../../contracts/api.dart';
import '../../core/design/design.dart';
import '../../rendering/rendering.dart';
import '../collaboration/work_data.dart';
import '../collaboration/work_ui.dart';
import '../files/files.dart';

class KnowledgeScreen extends StatelessWidget {
  const KnowledgeScreen({super.key, required this.exportFile});
  final FileExport exportFile;
  @override
  Widget build(BuildContext context) => WorkScope(
    titleKey: 'collaboration.nav.knowledge',
    child: (repo, p) => _Library(repo: repo, exportFile: exportFile),
  );
}

class _Library extends StatefulWidget {
  const _Library({required this.repo, required this.exportFile, this.folder});
  final WorkRepository repo;
  final FileExport exportFile;
  final Document? folder;
  @override
  State<_Library> createState() => _LibraryState();
}

class _LibraryState extends State<_Library> {
  String query = '';
  void open(Document node) {
    final origin = widget.repo.scope;
    final exportFile = widget.exportFile;
    openWorkPage<void>(context, switch (node.kind) {
      'folder' => WorkScope(
        titleKey: 'collaboration.nav.knowledge',
        origin: origin,
        child: (repo, p) =>
            _Library(repo: repo, folder: node, exportFile: exportFile),
      ),
      'file' => FileReader(
        origin: origin,
        id: node.id,
        name: node.title,
        attachment: true,
        exportFile: exportFile,
      ),
      _ => _Article(origin: origin, id: node.id),
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return WorkFeed<Document>(
      key: ValueKey(query),
      online: widget.repo.online,
      load: (_) => widget.repo.documents(query),
      visible: (d) =>
          query.isNotEmpty || d.str('parent_id') == (widget.folder?.id ?? '0'),
      title: widget.folder?.title ?? t('collaboration.nav.knowledge'),
      header: [
        WorkSearch(
          initial: query,
          label: 'collaboration.knowledge.search',
          search: (v) => setState(() => query = v),
        ),
      ],
      row: (d) => ListRow(
        title: d.title,
        leading: Icon(switch (d.kind) {
          'folder' => Icons.folder_outlined,
          'file' => Icons.attach_file,
          _ => Icons.article_outlined,
        }),
        subtitle: d.str('snippet').isNotEmpty
            ? d.str('snippet')
            : t(switch (d.kind) {
                'folder' => 'mobile.folder',
                'file' => 'mobile.attachment',
                _ => 'collaboration.knowledge.doc',
              }),
        onTap: () => open(d),
      ),
    );
  }
}

class _Article extends StatelessWidget {
  const _Article({required this.origin, required this.id});
  final ServerScope origin;
  final String id;
  @override
  Widget build(BuildContext context) => WorkScope(
    titleKey: 'collaboration.nav.knowledge',
    origin: origin,
    child: (repo, p) => WorkFeed<Document>(
      online: repo.online,
      load: (_) async => Batch([await repo.document(id)]),
      title: AppStrings.of(context).t('collaboration.nav.knowledge'),
      header: const [],
      row: (d) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          heading(d.title),
          if (d.body.isEmpty)
            EmptyState(title: AppStrings.of(context).t('mobile.empty'))
          else
            for (final block in readingBlocks(d.body)) ChatMarkdown(block),
        ],
      ),
    ),
  );
}
