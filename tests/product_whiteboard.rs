//! `whiteboard` 产品移植的离线测试：假 ToolCaller，不访问钉钉。
use std::sync::{Arc, Mutex};

use ding_bot::dingtalk::{DtError, ToolFuture};
use ding_bot::products::whiteboard::*;
use ding_bot::*;
use serde_json::{json, Value};

type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;
type Respond = Box<dyn Fn(&str, &Value) -> Result<Value, DtError> + Send + Sync>;

struct Mock {
    calls: Calls,
    respond: Respond,
}

impl ToolCaller for Mock {
    fn call(&self, product: &str, tool: &str, args: Value) -> ToolFuture {
        self.calls
            .lock()
            .unwrap()
            .push((product.into(), tool.into(), args.clone()));
        let r = (self.respond)(tool, &args);
        Box::pin(async move { r })
    }
}

fn bot_with(
    dry_run: bool,
    respond: impl Fn(&str, &Value) -> Result<Value, DtError> + Send + Sync + 'static,
) -> (DingTalkBot, Calls) {
    let calls: Calls = Default::default();
    let b = DingTalkBot::with_caller(
        BotOptions {
            dry_run,
            ..Default::default()
        },
        Arc::new(Mock {
            calls: calls.clone(),
            respond: Box::new(respond),
        }),
    );
    (b, calls)
}

fn calls(c: &Calls) -> Vec<(String, String, Value)> {
    c.lock().unwrap().clone()
}

fn last(c: &Calls) -> (String, String, Value) {
    c.lock().unwrap().last().cloned().unwrap()
}

fn summary(nodes: usize) -> Value {
    json!({ "nodeCount": nodes, "pageCount": 1, "readOnlyNodeCount": 0, "unknownNodeCount": 0,
            "resultBytes": 10, "resultSha256": "abc" })
}

fn snapshot(nodes: Value) -> Value {
    json!({ "schemaVersion": "1.0", "catalogVersion": "dml-v1",
            "pages": [ { "id": "p1", "nodes": nodes } ] })
}

const SOURCE: &str = r#"{"source":{"schemaVersion":"1.0","catalogVersion":"dml-v1","nodes":[{"id":"s1","type":"shape","x":40,"y":40,"width":120,"height":80,"geometry":"dml:roundRect"}]}}"#;

fn real_node() -> Value {
    json!({ "id": "r1", "type": "shape", "x": 40.2, "y": 40, "width": 120, "height": 80, "geometry": "dml:roundRect", "extra": 1 })
}

#[tokio::test]
async fn query_embedded_and_standalone() {
    let (b, c) = bot_with(false, |t, a| {
        Ok(match t {
            "read_whiteboard_content" => json!({ "success": true,
                "resultJson": snapshot(json!([ { "id": "n1", "type": "text" } ])).to_string(),
                "resultSummary": summary(1) }),
            _ => json!({ "success": true, "nodeId": a["nodeId"], "revision": 3, "view": a["view"],
                "resultSummary": summary(1) }),
        })
    });
    let r = b
        .whiteboard_query(WhiteboardQueryOptions {
            node: " doc1 ".into(),
            part_id: Some("part1".into()),
            ..Default::default()
        })
        .await;
    assert!(r.ok, "{r:?}");
    assert_eq!(
        last(&c),
        (
            "whiteboard".into(),
            "read_whiteboard_content".into(),
            json!({ "nodeId": "doc1", "partId": "part1" })
        )
    );
    let d = r.data.unwrap();
    assert_eq!(d["source"]["pages"][0]["nodes"][0]["id"], "n1");

    let r = b
        .whiteboard_query(WhiteboardQueryOptions {
            node: "wb1".into(),
            ..Default::default()
        })
        .await;
    assert!(r.ok, "{r:?}");
    assert_eq!(last(&c).2, json!({ "nodeId": "wb1", "view": "summary" }));
    assert_eq!(r.data.unwrap()["revision"], 3);

    let n = calls(&c).len();
    for o in [
        WhiteboardQueryOptions {
            node: " ".into(),
            ..Default::default()
        },
        WhiteboardQueryOptions {
            node: "d".into(),
            part_id: Some("p".into()),
            view: Some("all".into()),
            ..Default::default()
        },
        WhiteboardQueryOptions {
            node: "w".into(),
            view: Some("page".into()),
            ..Default::default()
        },
        WhiteboardQueryOptions {
            node: "w".into(),
            view: Some("x".into()),
            ..Default::default()
        },
    ] {
        assert!(!b.whiteboard_query(o).await.ok);
    }
    assert_eq!(calls(&c).len(), n);

    let (b, _) = bot_with(false, |_, a| {
        Ok(
            json!({ "success": true, "nodeId": a["nodeId"], "revision": 3, "view": "page",
            "resultSummary": summary(1) }),
        )
    });
    let r = b
        .whiteboard_query(WhiteboardQueryOptions {
            node: "w".into(),
            view: Some("page".into()),
            page_id: Some("p1".into()),
            ..Default::default()
        })
        .await;
    assert_eq!(r.error_code.as_deref(), Some("missing_result_payload"));
}

#[tokio::test]
async fn update_embedded_verifies_readback() {
    let (b, c) = bot_with(false, |t, a| {
        Ok(match t {
            "update_whiteboard" => {
                json!({ "success": true, "nodeId": a["nodeId"], "partId": a["partId"],
                "resultJson": { "mode": "append", "message": "ok", "createdNodeIds": ["r1"],
                                "idMap": { "s1": "r1" }, "deletedNodeCount": 0 } })
            }
            _ => json!({ "success": true, "resultJson": snapshot(json!([ real_node() ])),
                         "resultSummary": summary(1) }),
        })
    });
    let r = b
        .whiteboard_update(WhiteboardUpdateOptions {
            target: UpdateTarget {
                node: "doc1".into(),
                part_id: Some("part1".into()),
                ..Default::default()
            },
            source: SOURCE.into(),
            expected_source_digest: None,
        })
        .await;
    assert!(r.ok, "{r:?}");
    let v = calls(&c);
    assert_eq!(v[0].1, "update_whiteboard");
    assert_eq!(v[0].2["mode"], "append");
    assert!(v[0].2["nodes"].as_str().unwrap().contains("\"s1\""));
    assert_eq!(v[1].2, json!({ "nodeId": "doc1", "partId": "part1" }));
    let d = r.data.unwrap();
    assert_eq!(d["verified"], true);
    assert_eq!(d["receipt"]["idMap"], json!({ "s1": "r1" }));

    // 内嵌分支禁止独立白板参数
    let r = b
        .whiteboard_update(WhiteboardUpdateOptions {
            target: UpdateTarget {
                node: "doc1".into(),
                part_id: Some("part1".into()),
                request_id: Some("x".into()),
                ..Default::default()
            },
            source: SOURCE.into(),
            expected_source_digest: None,
        })
        .await;
    assert!(!r.ok);
}

#[tokio::test]
async fn update_standalone_and_committed_verification_failure() {
    let (b, c) = bot_with(false, |t, a| {
        Ok(match t {
            "update_whiteboard_content" => {
                json!({ "success": true, "nodeId": a["nodeId"], "mode": a["mode"],
                "pageId": "p1", "previousRevision": 12, "committedRevision": 13,
                "createdNodeIds": ["r1"], "deletedNodeCount": 0, "idempotentReplay": false, "message": "done" })
            }
            _ => json!({ "success": true, "nodeId": a["nodeId"], "revision": 13, "view": "page",
                "resultJson": snapshot(json!([ { "id": "r1", "type": "shape", "x": 99, "y": 40, "width": 120, "height": 80, "geometry": "dml:roundRect" } ])),
                "resultSummary": summary(1) }),
        })
    });
    let target = UpdateTarget {
        node: "wb1".into(),
        expected_revision: Some(12),
        request_id: Some("wb-update-001".into()),
        ..Default::default()
    };
    let r = b
        .whiteboard_update(WhiteboardUpdateOptions {
            target: target.clone(),
            source: SOURCE.into(),
            expected_source_digest: None,
        })
        .await;
    assert!(!r.ok);
    assert_eq!(r.error_code.as_deref(), Some("readback_field_mismatch"));
    let d = r.data.unwrap();
    assert_eq!(d["commitState"], "committed");
    assert_eq!(d["committedRevision"], 13);
    let v = calls(&c);
    assert_eq!(
        v[0].2,
        json!({ "nodeId": "wb1", "mode": "append", "nodes": v[0].2["nodes"], "expectedRevision": 12, "requestId": "wb-update-001" })
    );
    assert_eq!(
        v[1].2,
        json!({ "nodeId": "wb1", "view": "page", "pageId": "p1" })
    );

    // 独立白板缺 request-id / overwrite 缺 page-id
    let n = calls(&c).len();
    let mut t2 = target.clone();
    t2.request_id = None;
    assert!(
        !b.whiteboard_update(WhiteboardUpdateOptions {
            target: t2,
            source: SOURCE.into(),
            expected_source_digest: None
        })
        .await
        .ok
    );
    let ow = SOURCE.replace("{\"source\"", "{\"overwrite\":true,\"source\"");
    assert!(
        !b.whiteboard_update(WhiteboardUpdateOptions {
            target: target.clone(),
            source: ow,
            expected_source_digest: None
        })
        .await
        .ok
    );
    let bad = SOURCE.replace("\"width\":120", "\"width\":-1");
    assert!(
        !b.whiteboard_update(WhiteboardUpdateOptions {
            target: target.clone(),
            source: bad,
            expected_source_digest: None
        })
        .await
        .ok
    );
    let r = b
        .whiteboard_update(WhiteboardUpdateOptions {
            target,
            source: SOURCE.into(),
            expected_source_digest: Some(format!("sha256:{}", "0".repeat(64))),
        })
        .await;
    assert_eq!(r.error_code.as_deref(), Some("source_digest_mismatch"));
    assert_eq!(calls(&c).len(), n);
}

#[tokio::test]
async fn update_dry_run_preview_and_atomic_commands() {
    let (b, c) = bot_with(true, |_, _| Ok(json!({ "success": true })));
    let r = b
        .whiteboard_update(WhiteboardUpdateOptions {
            target: UpdateTarget {
                node: "wb1".into(),
                expected_revision: Some(0),
                request_id: Some("r-1".into()),
                ..Default::default()
            },
            source: SOURCE.into(),
            expected_source_digest: None,
        })
        .await;
    assert!(r.ok && r.dry_run);
    let d = r.data.unwrap();
    assert_eq!(d["receipt"], json!({ "dryRun": true, "executed": false }));
    assert_eq!(d["expectedRevision"], 0);
    assert_eq!(
        r.tool.as_deref(),
        Some("whiteboard/update_whiteboard_content")
    );

    let r = b
        .whiteboard_update_atomic(
            UpdateTarget {
                node: "doc".into(),
                part_id: Some("pt".into()),
                ..Default::default()
            },
            SOURCE,
        )
        .await;
    assert_eq!(r.tool.as_deref(), Some("whiteboard/update_whiteboard"));
    assert!(calls(&c).is_empty());

    b.whiteboard_query_atomic("wb", None, Some("all"), None)
        .await;
    assert_eq!(
        last(&c),
        (
            "whiteboard".into(),
            "get_whiteboard_detail".into(),
            json!({ "nodeId": "wb", "view": "all" })
        )
    );
}

#[tokio::test]
async fn export_and_create_with_content() {
    let (b, c) = bot_with(true, |_, _| Ok(json!({})));
    let r = b.whiteboard_export("wb1", Some("PDF"), "out").await;
    assert!(r.dry_run);
    assert_eq!(
        r.arguments.unwrap(),
        json!({ "nodeId": "wb1", "exportFormat": "pdf" })
    );
    assert!(!b.whiteboard_export("wb1", Some("svg"), "out").await.ok);
    assert!(b.whiteboard_export_get("j1", None, "out").await.dry_run);
    let r = b
        .whiteboard_create_with_content(WhiteboardCreateOptions {
            name: "N".into(),
            source: r#"{"schemaVersion":"1.0","catalogVersion":"dml-v1","nodes":[{"id":"a","type":"text"}]}"#.into(),
            request_id: "req-1".into(),
            folder: Some("f1".into()),
            ..Default::default()
        })
        .await;
    assert!(r.ok, "{r:?}");
    let d = r.data.unwrap();
    assert_eq!(d["nodeCount"], 1);
    assert_eq!(d["folderId"], "f1");
    assert!(d["sourceDigest"].as_str().unwrap().starts_with("sha256:"));
    assert!(calls(&c).is_empty());

    let (b, c) = bot_with(false, |t, a| {
        Ok(match t {
            "export_whiteboard" => json!({ "result": { "jobId": "j1" } }),
            "query_export_job" => {
                json!({ "result": { "jobId": a["jobId"], "status": "FAILED", "message": "boom" } })
            }
            _ => {
                json!({ "success": true, "result": { "nodeId": "w9", "requestId": a["requestId"], "revision": "0", "contentType": "WBD" } })
            }
        })
    });
    let r = b.whiteboard_export("wb1", None, "out").await;
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("status=FAILED"));
    assert_eq!(
        calls(&c)[1],
        (
            "whiteboard".into(),
            "query_export_job".into(),
            json!({ "jobId": "j1" })
        )
    );
    let r = b
        .whiteboard_create_with_content(WhiteboardCreateOptions {
            name: "N".into(),
            source: SOURCE.into(),
            request_id: "req-1".into(),
            ..Default::default()
        })
        .await;
    assert!(r.ok, "{r:?}");
    let (_, t, a) = last(&c);
    assert_eq!(t, "create_whiteboard");
    assert_eq!(a["requestId"], "req-1");
    assert!(a["source"]
        .as_str()
        .unwrap()
        .contains("\"schemaVersion\":\"1.0\""));
    assert_eq!(r.data.unwrap()["revision"], 0);
    assert!(
        !b.whiteboard_create_with_content(WhiteboardCreateOptions {
            name: "N".into(),
            source: SOURCE.into(),
            request_id: "bad id".into(),
            ..Default::default()
        })
        .await
        .ok
    );
}

#[tokio::test]
async fn templates() {
    let (b, c) = bot_with(false, |t, a| {
        Ok(match t {
            "save_team_whiteboard_tpl" => {
                json!({ "result": { "templateId": "t1", "requestId": a["requestId"], "scope": "team", "templateWorkspaceId": "tw" } })
            }
            "list_public_whiteboard_tpls" => {
                if a.get("nextCursor").is_some() {
                    json!({ "result": { "templates": [ { "templateId": "t2", "scope": "public" } ], "hasMore": false } })
                } else {
                    json!({ "result": { "templates": [ { "templateId": "t1", "scope": "public" } ], "hasMore": true, "nextCursor": "5" } })
                }
            }
            _ => {
                json!({ "result": { "templateId": a["templateId"], "templateScope": "personal", "nodeId": "w" } })
            }
        })
    });
    let r = b
        .whiteboard_template_save(TemplateScope::Team, "wb", "T", None, "req-1", Some("tw"))
        .await;
    assert!(r.ok, "{r:?}");
    assert_eq!(
        last(&c),
        (
            "whiteboard".into(),
            "save_team_whiteboard_tpl".into(),
            json!({ "sourceNodeId": "wb", "name": "T", "language": "zh_CN", "requestId": "req-1", "templateWorkspaceId": "tw" })
        )
    );
    let r = b
        .whiteboard_template_list(
            TemplateScope::Public,
            WhiteboardTemplateListOptions {
                page_all: true,
                ..Default::default()
            },
        )
        .await;
    assert!(r.ok, "{r:?}");
    assert_eq!(
        last(&c).2,
        json!({ "query": "", "maxResults": 20, "nextCursor": "5" })
    );
    assert_eq!(r.data.unwrap()["templates"].as_array().unwrap().len(), 2);
    assert!(
        !b.whiteboard_template_list(TemplateScope::Team, Default::default())
            .await
            .ok
    );
    let r = b
        .whiteboard_template_create(
            TemplateScope::Personal,
            WhiteboardTemplateCreateOptions {
                template_id: "t1".into(),
                name: Some("新白板".into()),
                request_id: "req-2".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(r.ok, "{r:?}");
    assert_eq!(
        last(&c),
        (
            "whiteboard".into(),
            "apply_personal_whiteboard_tpl".into(),
            json!({ "templateId": "t1", "name": "新白板", "requestId": "req-2" })
        )
    );
}
