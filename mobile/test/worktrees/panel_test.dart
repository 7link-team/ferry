import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/conversations/worktrees/panel.dart';
import 'worktrees_test.dart' show FakeApi;

class PanelApi extends FakeApi {
 @override
 Future<Json> get(String path,{Map<String,String>? query,bool userInitiated=false}) async {
 final page=await super.get(path,query:query);
 for(final row in asJsonList(page['items'])){
 row.addAll({'host_id':'3','branch':'x'*250,'state':'ready','version':1,'current':row['id']=='0','head_oid':'b'*40,'recycle_supported':true});
 }
 return page;
 }
}
void main(){
 testWidgets('320 px at 200%, 201 trees, read only and offline', (tester)async{
 tester.view.physicalSize=const Size(320,640);
 tester.view.devicePixelRatio=1;
 addTearDown(tester.view.resetPhysicalSize);
 addTearDown(tester.view.resetDevicePixelRatio);
 final api=PanelApi();
 const scope=ServerScope(serverId:'s',userId:'1',workspaceId:'w');
 Widget screen(bool live)=>ProviderScope(overrides:[
 apiClientProvider('s').overrideWithValue(api),
 activeScopeProvider.overrideWithValue(scope),
 activeWorkspaceProvider.overrideWithValue(const Workspace({'id':'w','permissions':['conversations.read']})),
 ],child:MaterialApp(theme:buildTheme(AppStyle.modern,Brightness.light),home:MediaQuery(data:const MediaQueryData(size:Size(320,640),textScaler:TextScaler.linear(2)),child:WorktreePanel(scope:scope,detail:const ConversationDetail({'id':'5','kind':'private','viewer_id':'1','owner_id':'1','host':{'supports_agent_worktree':true}}),live:live,onClose:(){}))));
 await tester.pumpWidget(screen(false));
 await tester.pumpAndSettle();
 expect(api.reads,isEmpty);
 await tester.pumpWidget(screen(true));
 await tester.pumpAndSettle();
 expect(api.reads,hasLength(3));
 expect(find.textContaining('x'*250),findsWidgets);
 expect(find.text(const AppStrings(Locale('en')).t('mobile.worktree.remove')),findsNothing);
 expect(tester.takeException(),isNull);
 expect(api.writes,isEmpty);
 });
}
