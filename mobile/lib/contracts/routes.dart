/// All locations live here; features never build paths by hand.
abstract final class Routes {
  static const inbox = '/inbox';
  static const conversations = '/conversations';
  static const collaboration = '/collaboration';
  static const workflow = '/workflow';
  static const more = '/more';
  static const servers = '/servers';
  static const addServer = '/servers/add';
  static String login(String serverId) => '/servers/$serverId/login';
  static String conversation(String id) => '/conversations/$id';
  static String conversationRun(String id, String nodeId) =>
      '/conversations/$id/runs/$nodeId';
  static String conversationTerminal(String id) =>
      '/conversations/$id/terminal';
  static String pipelineRun(String id) => '/workflow/pipeline-runs/$id';
  static String workflowExecution(String id) => '/workflow/executions/$id';
  static String workItem(String id) => '/collaboration/items/$id';
  static const hosts = '/more/hosts';
  static String host(String id) => '/more/hosts/$id';
  static String hostTerminal(String id) => '/more/hosts/$id/terminal';
  static const files = '/more/files';
  static const knowledge = '/more/knowledge';
  static const alerts = '/more/alerts';
  static const appearance = '/more/appearance';
  static const notifications = '/more/notifications';
  static const security = '/more/security';
  static const account = '/more/account';
}
