use super::*;
use crate::agents::tests::{admin, setup};
use crate::platform_tools::{Call, dispatch};
use base64::Engine;

async fn call_as(s: &AppState, scope: Scope, method: &str, path: &str, body: Value) -> Value {
    dispatch(
        s,
        scope,
        Call {
            method: method.into(),
            path: path.into(),
            body,
            ..Default::default()
        },
    )
    .await
    .unwrap()
}
async fn call(s: &AppState, method: &str, path: &str, body: Value) -> Value {
    call_as(s, admin(1), method, path, body).await
}
async fn upload_as(s: &AppState, scope: Scope, parent: &str, name: &str, text: &str) -> Value {
    let transfer = serde_json::from_value(json!({
        "data_base64": base64::engine::general_purpose::STANDARD.encode(text),
        "filename": name,
    }))
    .unwrap();
    dispatch(
        s,
        scope,
        Call {
            method: "POST".into(),
            path: format!("/files?parent_id={parent}&kind=file"),
            transfer: Some(transfer),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}
async fn upload(s: &AppState, parent: &str, name: &str, text: &str) -> Value {
    upload_as(s, admin(1), parent, name, text).await
}
async fn mkdir(s: &AppState, parent: &str, name: &str) -> Value {
    call(
        s,
        "POST",
        &format!(
            "/files?parent_id={parent}&kind=directory&name={}",
            urlencoding(name)
        ),
        Value::Null,
    )
    .await
}
fn urlencoding(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string()
}
fn id(v: &Value) -> String {
    v["data"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{v}"))
        .to_owned()
}
async fn roots(s: &AppState, scope: Scope) -> Vec<Value> {
    call_as(s, scope, "GET", "/files", Value::Null).await["data"]["items"]
        .as_array()
        .unwrap()
        .clone()
}
async fn names(s: &AppState, dir: &str) -> Vec<String> {
    let page = call(s, "GET", &format!("/files/{dir}/items"), Value::Null).await;
    let mut out: Vec<String> = page["data"]["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{page}"))
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_owned())
        .collect();
    out.sort();
    out
}
async fn item(s: &AppState, dir: &str, name: &str) -> Value {
    let page = call(s, "GET", &format!("/files/{dir}/items"), Value::Null).await;
    page["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("{name} in {page}"))
}
async fn op(s: &AppState, body: Value) -> Value {
    call(s, "POST", "/file-operations", body).await
}
fn other_user(id: i64) -> Scope {
    let mut scope = admin(1);
    scope.user.id = id.into();
    scope
}

#[tokio::test]
async fn folders_files_names_versions_and_paths() {
    let (_dir, s) = setup().await;
    let all = roots(&s, admin(1)).await;
    let scopes: Vec<&str> = all.iter().map(|r| r["scope"].as_str().unwrap()).collect();
    assert_eq!(
        scopes,
        [
            "workspace",
            "personal",
            "attachments",
            "knowledge",
            "workflows",
            "pipelines"
        ],
        "{all:?}"
    );
    let root = all[0]["id"].as_str().unwrap().to_owned();
    // Roots are created once.
    assert_eq!(roots(&s, admin(1)).await[0]["id"], all[0]["id"]);

    let docs = mkdir(&s, &root, "Docs").await;
    assert_eq!(docs["status"], 201, "{docs}");
    let docs = id(&docs);
    assert_eq!(mkdir(&s, &root, "DOCS").await["status"], 409);
    for bad in ["a:b", "CON", "x.", ""] {
        assert_eq!(mkdir(&s, &root, bad).await["status"], 422, "{bad}");
    }
    let file = upload(&s, &docs, "Plan.TXT", "hello").await;
    assert_eq!(file["status"], 201, "{file}");
    assert_eq!(file["data"]["extension"], "txt");
    assert_eq!(file["data"]["version"], 1);
    assert_eq!(file["data"]["size"], 5);
    assert_eq!(upload(&s, &docs, "plan.txt", "again").await["status"], 409);
    let file_id = id(&file);

    let page = call(&s, "GET", &format!("/files/{docs}/items"), Value::Null).await;
    assert_eq!(page["data"]["path"][0]["id"], root);
    assert_eq!(page["data"]["path"][1]["name"], "Docs");
    let content = call(
        &s,
        "GET",
        &format!("/files/{file_id}/content?disposition=inline"),
        Value::Null,
    )
    .await;
    assert_eq!(content["data"]["text"], "hello", "{content}");
    let found = call(
        &s,
        "GET",
        &format!("/files/{root}/-/docs/PLAN.txt"),
        Value::Null,
    )
    .await;
    assert_eq!(found["data"]["id"], file_id, "{found}");
    assert_eq!(
        call(
            &s,
            "GET",
            &format!("/files/{root}/-/docs/none"),
            Value::Null
        )
        .await["status"],
        404
    );

    // Rename needs the revision the caller saw.
    let stale = call(
        &s,
        "PATCH",
        &format!("/files/{file_id}"),
        json!({"name":"b.md","revision":7}),
    )
    .await;
    assert_eq!(stale["status"], 409);
    assert_eq!(stale["data"]["code"], 102002, "{stale}");
    let renamed = call(
        &s,
        "PATCH",
        &format!("/files/{file_id}"),
        json!({"name":"b.md","revision":1}),
    )
    .await;
    assert_eq!(renamed["data"]["extension"], "md", "{renamed}");
    assert_eq!(renamed["data"]["revision"], 2);
    assert_eq!(
        call(
            &s,
            "PATCH",
            &format!("/files/{root}"),
            json!({"name":"x","revision":1})
        )
        .await["status"],
        422
    );
    assert_eq!(
        call(
            &s,
            "DELETE",
            &format!("/files/{root}?revision=1"),
            Value::Null
        )
        .await["status"],
        422
    );

    // An empty new file has no content yet; paging keeps ids in order.
    for n in 0..3 {
        mkdir(&s, &docs, &format!("d{n}")).await;
    }
    let first = call(
        &s,
        "GET",
        &format!("/files/{docs}/items?limit=2"),
        Value::Null,
    )
    .await;
    assert_eq!(first["data"]["items"].as_array().unwrap().len(), 2);
    let next = first["data"]["next_after"].as_str().unwrap();
    let second = call(
        &s,
        "GET",
        &format!("/files/{docs}/items?limit=2&after={next}"),
        Value::Null,
    )
    .await;
    assert_eq!(second["data"]["items"].as_array().unwrap().len(), 2);
    assert!(second["data"]["next_after"].is_null());
}

#[tokio::test]
async fn trash_and_restore_whole_batches() {
    let (_dir, s) = setup().await;
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let docs = id(&mkdir(&s, &root, "Docs").await);
    let inner = id(&mkdir(&s, &docs, "Inner").await);
    upload(&s, &inner, "a.txt", "a").await;
    let solo = id(&upload(&s, &docs, "solo.txt", "s").await);
    // Trashed alone first: it keeps its own batch.
    assert_eq!(
        call(
            &s,
            "DELETE",
            &format!("/files/{solo}?revision=1"),
            Value::Null
        )
        .await["status"],
        200
    );
    let revision = item(&s, &root, "Docs").await["revision"].as_i64().unwrap();
    assert_eq!(
        call(
            &s,
            "DELETE",
            &format!("/files/{docs}?revision={}", revision + 1),
            Value::Null
        )
        .await["status"],
        409
    );
    let trashed = call(
        &s,
        "DELETE",
        &format!("/files/{docs}?revision={revision}"),
        Value::Null,
    )
    .await;
    assert!(trashed["data"]["batch_id"].is_string(), "{trashed}");
    assert!(names(&s, &root).await.is_empty());
    assert_eq!(
        call(&s, "GET", &format!("/files/{inner}/items"), Value::Null).await["status"],
        404
    );

    let bin = call(&s, "GET", "/files?state=trashed", Value::Null).await;
    let items = bin["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{bin}");
    let docs_entry = items.iter().find(|i| i["name"] == "Docs").unwrap();
    assert_eq!(docs_entry["restore_path"][0]["id"], root);
    // solo.txt's place (Docs) is itself in the bin.
    assert!(items.iter().find(|i| i["name"] == "solo.txt").unwrap()["restore_path"].is_null());

    // The name is taken now: ask for another one.
    mkdir(&s, &root, "docs").await;
    let rev = docs_entry["revision"].as_i64().unwrap();
    let taken = call(
        &s,
        "PATCH",
        &format!("/files/{docs}"),
        json!({"state":"active","revision":rev}),
    )
    .await;
    assert_eq!(taken["data"]["code"], 102001, "{taken}");
    let back = call(
        &s,
        "PATCH",
        &format!("/files/{docs}"),
        json!({"state":"active","revision":rev,"name":"Docs old"}),
    )
    .await;
    assert_eq!(back["data"]["name"], "Docs old", "{back}");
    assert_eq!(names(&s, &root).await, ["Docs old", "docs"]);
    assert_eq!(names(&s, &inner).await, ["a.txt"]);
    // The separately trashed file stayed in the bin and now restores into Docs.
    assert!(names(&s, &docs).await == ["Inner"]);
    let solo_entry =
        call(&s, "GET", "/files?state=trashed", Value::Null).await["data"]["items"][0].clone();
    assert_eq!(solo_entry["restore_path"][1]["name"], "Docs old");
    let restored = call(
        &s,
        "PATCH",
        &format!("/files/{solo}"),
        json!({"state":"active","revision":solo_entry["revision"]}),
    )
    .await;
    assert_eq!(restored["status"], 200, "{restored}");
    assert_eq!(names(&s, &docs).await, ["Inner", "solo.txt"]);
}

#[tokio::test]
async fn copy_and_move_ask_about_conflicts() {
    let (_dir, s) = setup().await;
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a = id(&mkdir(&s, &root, "A").await);
    let b = id(&mkdir(&s, &root, "B").await);
    let note = id(&upload(&s, &a, "note.txt", "one").await);
    upload(&s, &a, "keep.txt", "k").await;

    let copied = op(
        &s,
        json!({"action":"copy","destination_id":b,"sources":[note]}),
    )
    .await;
    assert_eq!(copied["data"]["created"], 1, "{copied}");
    // Same name again: conflicts come back, nothing changes.
    let asked = op(
        &s,
        json!({"action":"copy","destination_id":b,"sources":[note]}),
    )
    .await;
    assert_eq!(asked["status"], 409);
    assert_eq!(asked["data"]["code"], 102003, "{asked}");
    let conflict = &asked["data"]["data"]["conflicts"][0];
    assert_eq!(conflict["kind"], "file");
    assert_eq!(conflict["policies"], json!(["overwrite", "skip", "rename"]));
    let key = conflict["key"].as_str().unwrap();
    let revision = asked["data"]["data"]["space_revision"].as_i64().unwrap();
    // A decision must come with the revision the caller saw.
    let stale = op(&s, json!({"action":"copy","destination_id":b,"sources":[note],"observed_revision":revision - 1,"decisions":[{"conflict_key":key,"policy":"rename"}]})).await;
    assert_eq!(stale["data"]["code"], 102002, "{stale}");
    let renamed = op(&s, json!({"action":"copy","destination_id":b,"sources":[note],"observed_revision":revision,"decisions":[{"conflict_key":key,"policy":"rename"}]})).await;
    assert_eq!(renamed["data"]["created"], 1, "{renamed}");
    assert_eq!(names(&s, &b).await, ["note (1).txt", "note.txt"]);
    // Overwrite by policy adds a version.
    let over = op(
        &s,
        json!({"action":"copy","destination_id":b,"sources":[note],"file_policy":"overwrite"}),
    )
    .await;
    assert_eq!(over["data"]["overwritten"], 1, "{over}");
    assert_eq!(item(&s, &b, "note.txt").await["version"], 2);
    // Copying into the same folder can only keep both.
    let itself = op(
        &s,
        json!({"action":"copy","destination_id":a,"sources":[note]}),
    )
    .await;
    assert_eq!(
        itself["data"]["data"]["conflicts"][0]["policies"],
        json!(["rename"]),
        "{itself}"
    );
    assert_eq!(
        op(
            &s,
            json!({"action":"copy","destination_id":a,"sources":[note],"file_policy":"rename"})
        )
        .await["data"]["created"],
        1
    );

    // Directories: merge walks into the existing one, asking again inside.
    let a_in_b = op(&s, json!({"action":"copy","destination_id":b,"sources":[a],"directory_policy":"merge","file_policy":"skip"})).await;
    assert_eq!(a_in_b["data"]["created"], 4, "{a_in_b}");
    let merged = op(
        &s,
        json!({"action":"copy","destination_id":b,"sources":[a],"directory_policy":"ask"}),
    )
    .await;
    let conflict = &merged["data"]["data"]["conflicts"][0];
    assert_eq!(conflict["kind"], "directory", "{merged}");
    let key = conflict["key"].as_str().unwrap();
    let revision = merged["data"]["data"]["space_revision"].as_i64().unwrap();
    let deeper = op(&s, json!({"action":"copy","destination_id":b,"sources":[a],"observed_revision":revision,"decisions":[{"conflict_key":key,"policy":"merge"}]})).await;
    assert_eq!(deeper["data"]["code"], 102003, "{deeper}");
    assert_eq!(
        deeper["data"]["data"]["conflicts"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // A folder never goes into itself.
    assert_eq!(
        op(
            &s,
            json!({"action":"move","destination_id":a,"sources":[a]})
        )
        .await["status"],
        422
    );
    // Type clash: replace sends the target to the bin.
    upload(&s, &b, "A", "file named A").await;
    let replaced = op(&s, json!({"action":"move","destination_id":b,"sources":[a],"type_policy":"replace","directory_policy":"replace"})).await;
    assert_eq!(replaced["status"], 200, "{replaced}");
    assert!(replaced["data"]["recycled"].as_u64().unwrap() >= 1);
    assert!(!names(&s, &root).await.contains(&"A".to_owned()));
    let moved_a = item(&s, &b, "A").await;
    assert_eq!(moved_a["kind"], "directory");
    assert_eq!(
        names(&s, moved_a["id"].as_str().unwrap()).await,
        ["keep.txt", "note (1).txt", "note.txt"]
    );
}

#[tokio::test]
async fn retries_replay_and_keys_are_tied_to_one_request() {
    let (_dir, s) = setup().await;
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a = id(&mkdir(&s, &root, "A").await);
    let b = id(&mkdir(&s, &root, "B").await);
    let body = |dest: &str| {
        serde_json::from_value::<ops::Request>(
            json!({"action":"copy","destination_id":dest,"sources":[a]}),
        )
        .unwrap()
    };
    let first = ops::run(&s, &admin(1), "key-1", body(&b)).await.unwrap();
    let again = ops::run(&s, &admin(1), "key-1", body(&b)).await.unwrap();
    assert_eq!(first, again);
    assert_eq!(names(&s, &b).await, ["A"]);
    assert!(ops::run(&s, &admin(1), "key-1", body(&root)).await.is_err());
}

#[tokio::test]
async fn own_files_stay_private_and_roles_apply() {
    let (_dir, s) = setup().await;
    let mine = roots(&s, admin(1)).await[1].clone();
    assert_eq!(mine["scope"], "personal");
    let mine = mine["id"].as_str().unwrap().to_owned();
    let secret = id(&upload(&s, &mine, "secret.txt", "mine").await);
    let other = other_user(77);
    let theirs = roots(&s, other.clone()).await;
    assert!(theirs.iter().all(|r| r["id"] != mine));
    assert_eq!(
        call_as(
            &s,
            other.clone(),
            "GET",
            &format!("/files/{mine}/items"),
            Value::Null
        )
        .await["status"],
        404
    );
    assert_eq!(
        call_as(
            &s,
            other.clone(),
            "GET",
            &format!("/files/{secret}/content"),
            Value::Null
        )
        .await["status"],
        404
    );
    // Their own root takes uploads even without workspace write roles.
    let mut reader = other_user(78);
    reader.permissions.retain(|p| p.ends_with(".read"));
    let roots_of_reader = roots(&s, reader.clone()).await;
    let workspace = roots_of_reader[0]["id"].as_str().unwrap().to_owned();
    let own = roots_of_reader[1]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        upload_as(&s, reader.clone(), &workspace, "x.txt", "x").await["status"],
        403
    );
    assert_eq!(
        upload_as(&s, reader.clone(), &own, "x.txt", "x").await["status"],
        201
    );
    // Moving someone's private file out is not possible for others.
    let moved = call_as(
        &s,
        other,
        "POST",
        "/file-operations",
        json!({"action":"move","destination_id":workspace,"sources":[secret]}),
    )
    .await;
    assert_eq!(moved["status"], 404, "{moved}");
}

#[tokio::test]
async fn attachments_are_read_only_and_copy_in() {
    let (_dir, s) = setup().await;
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let attachment = crate::collaboration::tests::knowledge_library::text_file(
        &s,
        "spec.txt",
        "attached",
        false,
        crate::db::now(),
    )
    .await;
    let listed = call(&s, "GET", "/files/1/items", Value::Null).await;
    assert_eq!(listed["data"]["items"][0]["name"], "spec.txt", "{listed}");
    assert_eq!(listed["data"]["items"][0]["readonly"], true);
    let attachment = attachment.to_string();
    assert_eq!(
        call(
            &s,
            "GET",
            &format!("/files/{attachment}/content"),
            Value::Null
        )
        .await["data"]["text"],
        "attached"
    );
    assert_eq!(
        call(
            &s,
            "DELETE",
            &format!("/files/{attachment}?revision=0"),
            Value::Null
        )
        .await["status"],
        403
    );
    assert_eq!(
        op(
            &s,
            json!({"action":"move","destination_id":root,"sources":[attachment]})
        )
        .await["status"],
        403
    );
    let copied = op(
        &s,
        json!({"action":"copy","destination_id":root,"sources":[attachment]}),
    )
    .await;
    assert_eq!(copied["data"]["created"], 1, "{copied}");
    let copy = item(&s, &root, "spec.txt").await;
    assert_eq!(
        call(
            &s,
            "GET",
            &format!("/files/{}/content", copy["id"].as_str().unwrap()),
            Value::Null
        )
        .await["data"]["text"],
        "attached"
    );
}

#[tokio::test]
async fn library_uploads_join_the_tree_and_search_follows_it() {
    let (_dir, s) = setup().await;
    let old = crate::collaboration::tests::knowledge_library::text_file(
        &s,
        "handbook.md",
        "rules",
        true,
        crate::db::now(),
    )
    .await;
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(names(&s, &root).await, ["handbook.md"]);
    // Library files are managed in folders, not deleted underneath them.
    let refused = crate::collaboration::library::remove(
        State(s.clone()),
        admin(1),
        Path(("1".into(), old.into())),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, 409);
    let hits = call(&s, "GET", "/knowledge-search?q=handbook", Value::Null).await;
    assert_eq!(hits["data"]["items"][0]["title"], "handbook.md", "{hits}");
    let entry = item(&s, &root, "handbook.md").await;
    call(
        &s,
        "PATCH",
        &format!("/files/{}", entry["id"].as_str().unwrap()),
        json!({"name":"rules.md","revision":entry["revision"]}),
    )
    .await;
    let hits = call(&s, "GET", "/knowledge-search?q=rules", Value::Null).await;
    assert_eq!(hits["data"]["items"][0]["title"], "rules.md", "{hits}");
    let entry = item(&s, &root, "rules.md").await;
    call(
        &s,
        "DELETE",
        &format!(
            "/files/{}?revision={}",
            entry["id"].as_str().unwrap(),
            entry["revision"]
        ),
        Value::Null,
    )
    .await;
    let hits = call(&s, "GET", "/knowledge-search?q=rules", Value::Null).await;
    assert!(
        hits["data"]["items"].as_array().unwrap().is_empty(),
        "{hits}"
    );
}

async fn import(s: &AppState, parent: &str, name: &str, bytes: &[u8]) -> Value {
    let transfer = serde_json::from_value(json!({
        "data_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "filename": name,
    }))
    .unwrap();
    dispatch(
        s,
        admin(1),
        Call {
            method: "POST".into(),
            path: format!("/knowledge-docs/import?parent_id={parent}"),
            transfer: Some(transfer),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn knowledge_imports_files_and_shows_the_files_it_uses() {
    let (_dir, s) = setup().await;
    let folder = id(&call(
        &s,
        "POST",
        "/knowledge-docs",
        json!({"kind": "folder", "title": "手册"}),
    )
    .await);
    // Markdown becomes the body as it is, titled by the file name.
    let manual = import(
        &s,
        &folder,
        "部署.md",
        "# 部署
先备份。"
            .as_bytes(),
    )
    .await;
    assert_eq!(manual["data"]["title"], "部署", "{manual}");
    assert_eq!(
        manual["data"]["body"],
        "# 部署
先备份。"
    );
    assert_eq!(manual["data"]["parent_id"], folder);
    // Anything without text is linked (images inline), and the file stays with the document.
    let shot = import(&s, &folder, "shot.png", b"not really a png").await;
    let body = shot["data"]["body"].as_str().unwrap();
    assert!(
        body.starts_with("![shot.png](/api/workspaces/") && body.contains("/collaboration-files/"),
        "{body}"
    );
    // The file library shows it under the knowledge base's folders, not among work item attachments.
    let root = sources::KNOWLEDGE.to_string();
    assert_eq!(names(&s, &root).await, ["手册"]);
    assert_eq!(names(&s, &folder).await, ["shot.md", "shot.png", "部署.md"]);
    let path =
        call(&s, "GET", &format!("/files/{folder}/items"), Value::Null).await["data"]["path"]
            .clone();
    assert_eq!(
        path.as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["knowledge", "手册"]
    );
    assert!(
        !names(&s, &sources::ATTACHMENTS.to_string())
            .await
            .contains(&"shot.png".to_owned())
    );
    // Once a work item uses it too, it is an attachment as well.
    call(
        &s,
        "POST",
        "/work-items",
        json!({"kind": "task", "title": "看图", "description": body}),
    )
    .await;
    assert!(
        names(&s, &sources::ATTACHMENTS.to_string())
            .await
            .contains(&"shot.png".to_owned())
    );
    // Its bytes open from the tree.
    let file = item(&s, &folder, "shot.png").await;
    assert_eq!(file["readonly"], true);
    // A document opens as its Markdown and copies into a folder as a file.
    let doc = item(&s, &folder, "部署.md").await;
    assert_eq!(doc["readonly"], true);
    assert_eq!(doc["detected_type"], "text/markdown");
    let doc_id = doc["id"].as_str().unwrap().to_owned();
    let content = call(
        &s,
        "GET",
        &format!("/files/{doc_id}/content?disposition=inline"),
        Value::Null,
    )
    .await;
    assert_eq!(
        content["data"]["text"],
        "# 部署
先备份。",
        "{content}"
    );
    let mine = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let copied = op(&s, json!({"action": "copy", "sources": [doc_id], "destination_id": mine, "observed_revision": 0})).await;
    assert_eq!(copied["status"], 200, "{copied}");
    assert!(names(&s, &mine).await.contains(&"部署.md".to_owned()));
    let moved = op(&s, json!({"action": "move", "sources": [doc_id], "destination_id": mine, "observed_revision": 0})).await;
    assert_ne!(moved["status"], 200, "{moved}");
    // A draft waiting to be confirmed stays out.
    let draft = id(&call(
        &s,
        "POST",
        "/knowledge-docs",
        json!({"kind": "doc", "title": "草稿", "parent_id": folder, "body": "x"}),
    )
    .await);
    crate::entities::knowledge_docs::Entity::update_many()
        .col_expr(
            crate::entities::knowledge_docs::Column::Status,
            sea_orm::sea_query::Expr::value("draft"),
        )
        .filter(crate::entities::knowledge_docs::Column::Id.eq(draft.parse::<i64>().unwrap()))
        .exec(&s.db)
        .await
        .unwrap();
    assert!(!names(&s, &folder).await.contains(&"草稿.md".to_owned()));
}

#[tokio::test]
async fn workflow_run_files_and_pipeline_artifacts_show_by_run() {
    use crate::entities::{
        pipeline_artifacts, pipeline_runs, pipelines, workflow_executions, workflow_files as wf,
        workflows,
    };
    use sea_orm::{EntityTrait, IntoActiveModel};
    let (_dir, s) = setup().await;
    let ws = i64::from(admin(1).workspace_id);
    let mine = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // A run file is an asset the run stored, named by its node.
    let uploaded = upload(&s, &mine, "seed.txt", "report body").await;
    let asset = crate::entities::collab_files::Entity::find()
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.name == "seed.txt")
        .unwrap()
        .asset_id;
    assert_eq!(uploaded["status"], 201);
    let mut flow = crate::migration::workflow_tests::definition(700);
    flow.workspace_id = ws;
    flow.name = "日报".into();
    flow.owner_id = Some(i64::from(admin(1).user.id));
    workflows::Entity::insert(flow.into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    let mut run = crate::migration::workflow_tests::execution(701);
    run.workspace_id = ws;
    run.workflow_id = 700;
    run.number = 3;
    workflow_executions::Entity::insert(run.into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    wf::Entity::insert(
        wf::Model {
            id: 702,
            workspace_id: ws,
            workflow_id: 700,
            execution_id: 701,
            node_id: "write".into(),
            asset_id: asset,
            name: "report.txt".into(),
            mime: "text/plain".into(),
            size: 11,
            created_at: 5,
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    let all = roots(&s, admin(1)).await;
    let scopes: Vec<&str> = all.iter().map(|r| r["scope"].as_str().unwrap()).collect();
    assert!(
        scopes.contains(&"workflows") && scopes.contains(&"pipelines"),
        "{scopes:?}"
    );
    assert_eq!(names(&s, &sources::WORKFLOWS.to_string()).await, ["日报"]);
    assert_eq!(names(&s, "700").await, ["#3"]);
    assert_eq!(names(&s, "701").await, ["report.txt"]);
    let content = call(
        &s,
        "GET",
        "/files/702/content?disposition=inline",
        Value::Null,
    )
    .await;
    assert_eq!(content["data"]["text"], "report body", "{content}");
    let path = call(&s, "GET", "/files/701/items", Value::Null).await["data"]["path"].clone();
    assert_eq!(
        path.as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["workflows", "日报", "#3"]
    );
    // Pipeline artifacts, by pipeline and run; expired ones are gone.
    pipelines::Entity::insert(
        pipelines::Model {
            id: 800,
            workspace_id: ws,
            owner_id: Some(i64::from(admin(1).user.id)),
            name: "构建".into(),
            group_id: 0,
            application_id: 0,
            repository_id: 0,
            definition: "{}".into(),
            target_kind: String::new(),
            target_ref: 0,
            description: String::new(),
            created_at: 1,
            updated_at: 1,
            version: 1,
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    let mut build = crate::pipelines::runs::lease_tests::run(801);
    build.workspace_id = ws;
    build.pipeline_id = 800;
    build.number = 9;
    pipeline_runs::Entity::insert(build.into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    for (id, path, expires) in [(802, "dist/app.zip", 0), (803, "old.zip", 1)] {
        pipeline_artifacts::Entity::insert(
            pipeline_artifacts::Model {
                id,
                workspace_id: ws,
                pipeline_id: 800,
                run_id: 801,
                path: path.into(),
                sha256: String::new(),
                size: 4,
                mode: 0,
                created_at: 1,
                expires_at: expires,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
    }
    assert_eq!(names(&s, &sources::PIPELINES.to_string()).await, ["构建"]);
    assert_eq!(names(&s, "800").await, ["#9"]);
    assert_eq!(names(&s, "801").await, ["app.zip"]);
    let artifact = item(&s, "801", "app.zip").await;
    assert_eq!(artifact["readonly"], true);
    assert_eq!(artifact["detected_type"], "application/zip");
    // Someone who may not view the workflow or pipeline sees neither.
    let other = other_user(99);
    assert!(
        call_as(&s, other.clone(), "GET", "/files/701/items", Value::Null).await["status"] != 200
    );
    assert!(call_as(&s, other, "GET", "/files/802/content", Value::Null).await["status"] != 200);
    // Neither moves out of its run.
    let moved = op(&s, json!({"action": "move", "sources": ["702"], "destination_id": mine, "observed_revision": 0})).await;
    assert_ne!(moved["status"], 200, "{moved}");
}

#[tokio::test]
async fn workspace_limits_override_the_platform_and_show_usage() {
    use crate::entities::{platform_state, workspace_resource_limits as wl};
    use sea_orm::{ActiveModelTrait, EntityTrait, Set, sea_query::Expr};
    let (_dir, s) = setup().await;
    let ws = i64::from(admin(1).workspace_id);
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let set = |config: &'static str| {
        let db = s.db.clone();
        async move {
            wl::Entity::delete_by_id(ws).exec(&db).await.unwrap();
            wl::ActiveModel {
                workspace_id: Set(ws),
                config: Set(config.into()),
                updated_at: Set(1),
            }
            .insert(&db)
            .await
            .unwrap();
        }
    };
    // The platform allows 4 bytes per file and 100 in all.
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::ResourceConfig,
            Expr::value(r#"{"file_upload_bytes":4,"file_total_bytes":100}"#),
        )
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(upload(&s, &root, "a.txt", "12345").await["status"], 413);
    // Its own, larger limit wins.
    set(r#"{"file_upload_bytes":8}"#).await;
    assert_eq!(upload(&s, &root, "a.txt", "12345").await["status"], 201);
    let usage = call(&s, "GET", "/files", Value::Null).await["data"]["usage"].clone();
    assert_eq!(usage["upload_bytes"], 8, "{usage}");
    assert_eq!(usage["total_bytes"], 100, "the total follows the platform");
    assert_eq!(usage["used_bytes"], 5);
    // A smaller total wins too; null is unlimited.
    set(r#"{"file_total_bytes":6}"#).await;
    assert_eq!(upload(&s, &root, "b.txt", "xyz").await["status"], 409);
    set(r#"{"file_upload_bytes":null,"file_total_bytes":null}"#).await;
    assert_eq!(upload(&s, &root, "b.txt", "123456789").await["status"], 201);
    let usage = call(&s, "GET", "/files", Value::Null).await["data"]["usage"].clone();
    assert_eq!(usage["total_bytes"], Value::Null);
    assert_eq!(usage["upload_bytes"], Value::Null);
    // Only file limits, as positive whole numbers or null.
    use crate::accounts::resource_policy::workspace_limits;
    assert!(workspace_limits(&json!({"file_count": 1})).is_err());
    assert!(workspace_limits(&json!({"file_total_bytes": 0})).is_err());
    assert_eq!(
        workspace_limits(&json!({"file_total_bytes": null})).unwrap()["file_total_bytes"],
        Value::Null
    );
}

#[tokio::test]
async fn versions_list_open_and_restore() {
    let (_dir, s) = setup().await;
    let root = roots(&s, admin(1)).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a = id(&mkdir(&s, &root, "A").await);
    let b = id(&mkdir(&s, &root, "B").await);
    let first = id(&upload(&s, &b, "plan.txt", "first").await);
    let second = id(&upload(&s, &a, "plan.txt", "second").await);
    op(
        &s,
        json!({"action":"copy","destination_id":b,"sources":[second],"file_policy":"overwrite"}),
    )
    .await;
    let list = call(&s, "GET", &format!("/files/{first}/versions"), Value::Null).await;
    let items = list["data"]["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"))
        .clone();
    assert_eq!(items.len(), 2, "{list}");
    assert_eq!(items[0]["number"], 2);
    assert_eq!(items[0]["current"], true);
    assert_eq!(list["data"]["restorable"], true);
    let older = items[1]["id"].as_str().unwrap().to_owned();
    let text = call(
        &s,
        "GET",
        &format!("/files/{first}/versions/{older}/content?disposition=inline"),
        Value::Null,
    )
    .await;
    assert_eq!(text["data"]["text"], "first", "{text}");
    // Restoring needs the revision the caller saw, and adds a version.
    let revision = list["data"]["revision"].as_i64().unwrap();
    let stale = call(
        &s,
        "POST",
        &format!("/files/{first}/versions/{older}/restore"),
        json!({"revision": revision - 1}),
    )
    .await;
    assert_eq!(stale["data"]["code"], 102002, "{stale}");
    let restored = call(
        &s,
        "POST",
        &format!("/files/{first}/versions/{older}/restore"),
        json!({"revision": revision}),
    )
    .await;
    assert_eq!(restored["data"]["version"], 3, "{restored}");
    let now = call(
        &s,
        "GET",
        &format!("/files/{first}/content?disposition=inline"),
        Value::Null,
    )
    .await;
    assert_eq!(now["data"]["text"], "first");
    assert_eq!(
        call(&s, "GET", &format!("/files/{first}/versions"), Value::Null).await["data"]["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // Someone who may not read it sees no versions.
    let mine = roots(&s, admin(1)).await[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let private = id(&upload(&s, &mine, "own.txt", "x").await);
    assert_ne!(
        call_as(
            &s,
            other_user(77),
            "GET",
            &format!("/files/{private}/versions"),
            Value::Null
        )
        .await["status"],
        200
    );

    // A knowledge document lists its document history, read-only.
    let doc = id(&call(
        &s,
        "POST",
        "/knowledge-docs",
        json!({"kind": "doc", "title": "说明", "body": "v1"}),
    )
    .await);
    call(
        &s,
        "PATCH",
        &format!("/knowledge-docs/{doc}"),
        json!({"body": "v2"}),
    )
    .await;
    let list = call(&s, "GET", &format!("/files/{doc}/versions"), Value::Null).await;
    let items = list["data"]["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"))
        .clone();
    assert_eq!(items.len(), 2, "{list}");
    assert_eq!(list["data"]["restorable"], false);
    let older = items[1]["id"].as_str().unwrap().to_owned();
    let text = call(
        &s,
        "GET",
        &format!("/files/{doc}/versions/{older}/content?disposition=inline"),
        Value::Null,
    )
    .await;
    assert_eq!(text["data"]["text"], "v1", "{text}");
    let current = call(
        &s,
        "GET",
        &format!("/files/{doc}/versions/{doc}/content?disposition=inline"),
        Value::Null,
    )
    .await;
    assert_eq!(current["data"]["text"], "v2", "{current}");
    assert_ne!(
        call(
            &s,
            "POST",
            &format!("/files/{doc}/versions/{older}/restore"),
            json!({"revision": 1})
        )
        .await["status"],
        200
    );
}
