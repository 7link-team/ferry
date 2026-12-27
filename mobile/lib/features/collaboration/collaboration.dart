import 'package:flutter/material.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart';
import '../../rendering/rendering.dart';
import '../files/files.dart';
import 'work_data.dart';
import 'work_ui.dart';

part 'work_item.dart';

class CollaborationScreen extends StatelessWidget {
  const CollaborationScreen({super.key});
  @override
  Widget build(BuildContext context) => WorkScope(
    allowGoals: true,
    child: (repo, p) => _Lists(repo: repo, permissions: p),
  );
}

class _Lists extends StatefulWidget {
  const _Lists({required this.repo, required this.permissions});
  final WorkRepository repo;
  final Set<String> permissions;
  @override
  State<_Lists> createState() => _ListsState();
}

class _ListsState extends State<_Lists> {
  late String view = widget.permissions.contains('collaboration.read')
      ? 'mine'
      : 'okr';
  String query = '', status = '', priority = '';
  int revision = 0;
  Future<void> create() async {
    final repo = widget.repo;
    final selected = kinds.contains(view) ? view : 'task';
    final result = await openWorkPage<WorkItem>(
      context,
      WorkScope(
        origin: repo.scope,
        child: (r, p) => p.contains('collaboration.create')
            ? _Create(repo: r, kind: selected)
            : WorkPage(
                children: [
                  EmptyState(
                    title: AppStrings.of(context).t('mobile.forbidden'),
                  ),
                ],
              ),
      ),
    );
    if (mounted && result != null) open(result.id);
  }

  Future<void> open(String id) async {
    await context.push(Routes.workItem(id));
    if (mounted) setState(() => revision++);
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final repo = widget.repo;
    final mine = view == 'mine';
    final views = {
      if (widget.permissions.contains('collaboration.read')) ...{
        'mine': t('collaboration.mine.title'),
        'all': t('mobile.workItems'),
        'goal': t('collaboration.nav.goals'),
        for (final k in kinds) k: t('collaboration.nav.${k}s'),
      },
      if (widget.permissions.contains('okr.read'))
        'okr': t('collaboration.okr.title'),
    };
    final header = <Widget>[
      _pick(
        context,
        t('collaboration.view.list'),
        view,
        views,
        (key) => setState(() {
          view = key;
          query = status = priority = '';
        }),
      ),
    ];
    if (view == 'okr') {
      return WorkFeed<Goal>(
        title: t('collaboration.nav'),
        online: repo.online,
        header: header,
        load: (cursor) => repo.goals(null, cursor),
        row: (g) => ListRow(
          title: g.title,
          subtitle: [
            if ([
              'active',
              'archived',
              'closed',
              'draft',
            ].contains(g.str('state')))
              t('collaboration.okr.${g.str("state")}'),
            g.str('start_date'),
            g.str('end_date'),
          ].where((v) => v.isNotEmpty).join(' · '),
          onTap: () => openWorkPage<void>(
            context,
            WorkScope(
              origin: repo.scope,
              allowGoals: true,
              child: (r, p) => p.contains('okr.read')
                  ? _Objective(repo: r, goal: g)
                  : WorkPage(
                      children: [EmptyState(title: t('mobile.forbidden'))],
                    ),
            ),
          ),
        ),
      );
    }
    return WorkFeed<WorkItem>(
      title: t('collaboration.nav'),
      actions: [
        if (widget.permissions.contains('collaboration.create') &&
            view != 'goal')
          IconButton(
            tooltip: t('collaboration.new'),
            onPressed: repo.online ? create : null,
            icon: const Icon(Icons.add),
          ),
      ],
      key: ValueKey((view, status, priority, query, revision)),
      online: repo.online,
      load: (cursor) => repo.items(
        mine: mine,
        kind: mine || view == 'all' ? '' : view,
        status: status,
        priority: priority,
        query: query,
        cursor: cursor,
      ),
      header: [
        WorkSearch(initial: query, search: (v) => setState(() => query = v)),
        Wrap(
          spacing: 6,
          runSpacing: 4,
          children: [
            ...header,
            _pick(
              context,
              t('collaboration.status'),
              status,
              {
                '': t('collaboration.filter.all'),
                for (final s in mine ? statuses.take(3) : statuses)
                  s: _status(context, s, view),
              },
              (v) => setState(() => status = v),
            ),
            _pick(
              context,
              t('collaboration.priority'),
              priority,
              {
                '': t('collaboration.filter.all'),
                for (final v in priorities) v: t('collaboration.priority.$v'),
              },
              (v) => setState(() => priority = v),
            ),
          ],
        ),
      ],
      row: (item) => ListRow(
        title: '#${item.integer("number")} ${item.title}',
        subtitle: _summary(context, item),
        onTap: () => open(item.id),
      ),
    );
  }
}

String _status(BuildContext context, String value, String kind) {
  if (!statuses.contains(value)) return value;
  return AppStrings.of(context).t(
    'collaboration.status.${kind == "defect" && value == "done" ? "fixed" : value}',
  );
}

String _summary(BuildContext context, WorkItem item) {
  final t = AppStrings.of(context).t;
  final stage = Entry(item.map('stage')).str('name');
  return [
    if (kinds.contains(item.kind) || item.goal)
      t('collaboration.kind.${item.kind}'),
    stage.isEmpty ? _status(context, item.status, item.kind) : stage,
    if (item.raw['progress'] != null) '${item.str("progress")}%',
    Entry(item.map('assignee')).str('name'),
    item.str('due_date'),
  ].where((s) => s.isNotEmpty).join(' · ');
}

Widget _pick(
  BuildContext context,
  String label,
  String selected,
  Map<String, String> values,
  ValueChanged<String> choose,
) {
  return OutlinedButton(
    style: OutlinedButton.styleFrom(
      minimumSize: const Size(44, 44),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      shape: const StadiumBorder(),
      side: BorderSide(color: Theme.of(context).colorScheme.outlineVariant),
      backgroundColor: Theme.of(context).colorScheme.surfaceContainerLow,
    ),
    onPressed: () async {
      final result = await openWorkPage<String>(
        context,
        Builder(
          builder: (ctx) => WorkPage(
            title: label,
            children: [
              for (final e in values.entries)
                ListRow(
                  title: e.value,
                  trailing: e.key == selected ? const Icon(Icons.check) : null,
                  onTap: () => Navigator.pop(ctx, e.key),
                ),
            ],
          ),
        ),
      );
      if (result != null && context.mounted) choose(result);
    },
    child: Text('$label · ${values[selected]} ▾'),
  );
}

class _Objective extends StatelessWidget {
  const _Objective({required this.repo, required this.goal});
  final WorkRepository repo;
  final Goal goal;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return WorkFeed<Goal>(
      title: goal.title,
      online: repo.online,
      load: (cursor) => repo.goals(goal.id, cursor),
      header: [
        if (goal.str('description').isNotEmpty) Text(goal.str('description')),
        heading(t('collaboration.okr.keyResults')),
      ],
      row: (result) => ListRow(
        title: result.title,
        subtitle: [
          result.percent == null
              ? t('collaboration.okr.noData')
              : '${result.percent}%',
          if (result.map('current')['actual_value'] != null)
            '${result.map("current")["actual_value"]} / ${result.str("target_value")} ${result.str("unit")}',
        ].join(' · '),
      ),
    );
  }
}

class _Create extends StatefulWidget {
  const _Create({required this.repo, required this.kind});
  final WorkRepository repo;
  final String kind;
  @override
  State<_Create> createState() => _CreateState();
}

class _CreateState extends State<_Create> {
  late String kind = widget.kind;
  String priority = 'medium', severity = 'major';
  final title = TextEditingController(), description = TextEditingController();
  bool busy = false;
  Object? error;
  @override
  void dispose() {
    title.dispose();
    description.dispose();
    super.dispose();
  }

  Future<void> submit() async {
    if (busy || !widget.repo.online) return;
    setState(() {
      busy = true;
      error = null;
    });
    try {
      final item = await widget.repo.create(
        kind,
        title.text,
        description.text,
        priority,
        severity,
      );
      if (mounted) Navigator.pop(context, item);
    } catch (e) {
      if (mounted) {
        setState(() {
          busy = false;
          error = e;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final valid =
        title.text.trim().isNotEmpty &&
        title.text.trim().runes.length <= 200 &&
        description.text.runes.length <= 100000;
    return WorkPage(
      title: t('collaboration.new'),
      offline: !widget.repo.online && !showsOfflineError(error),
      children: [
        AbsorbPointer(
          absorbing: busy,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _pick(context, t('collaboration.kind'), kind, {
                for (final v in kinds) v: t('collaboration.kind.$v'),
              }, (v) => setState(() => kind = v)),
              Text(t('collaboration.title')),
              Semantics(
                label: t('collaboration.title'),
                child: TextField(
                  controller: title,
                  readOnly: busy,
                  maxLength: 200,
                  maxLines: null,
                  decoration: InputDecoration(hintText: t('mobile.required')),
                  onChanged: (_) => setState(() {}),
                ),
              ),
              Text(t('collaboration.description')),
              Semantics(
                label: t('collaboration.description'),
                child: TextField(
                  controller: description,
                  readOnly: busy,
                  minLines: 3,
                  maxLines: 7,
                  maxLength: 100000,
                  onChanged: (_) => setState(() {}),
                ),
              ),
              _pick(
                context,
                t('collaboration.priority'),
                priority,
                {for (final v in priorities) v: t('collaboration.priority.$v')},
                (v) => setState(() => priority = v),
              ),
              if (kind == 'defect')
                _pick(
                  context,
                  t('collaboration.severity'),
                  severity,
                  {
                    for (final v in severities)
                      v: t('collaboration.severity.$v'),
                  },
                  (v) => setState(() => severity = v),
                ),
            ],
          ),
        ),
        if (error != null)
          Text(
            errorLabel(context, error),
            style: TextStyle(color: AppTokens.of(context).destructive),
          ),
        FilledButton(
          onPressed: valid && !busy && widget.repo.online ? submit : null,
          child: Text(t(busy ? 'mobile.submitting' : 'common.create')),
        ),
      ],
    );
  }
}
