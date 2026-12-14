//! 个人事件：订阅控制面、Stream 长连接、事件投影。
//!
//! 移植自 dws `event +listen-im` 的整条链路（`internal/app/event_listen_im.go`、
//! `event_personal_command.go`、`internal/event/personal`、`internal/event/source/personal.go`、
//! `internal/event/dedup`），但在进程内完成：不起 `_bus` 守护进程、没有 IPC。
//!
//! 流程：`POST {MCP}/dws/subscription/user` 按 EventKey 建订阅 → `POST {MCP}/stream/connections/ticket`
//! 取票 → WebSocket 收帧并 ACK → 去重 → 按 (subscribe_id, event_type) 路由 → 投影成与
//! `dws ... -f ndjson` 相同的扁平 JSON → 退出时逆序取消订阅。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::auth::Session;
use super::config;
use super::error::{DtError, DtResult, ErrorKind};

/* ------------------------------------------------------------------ */
/* EventKey                                                            */
/* ------------------------------------------------------------------ */

pub const EVENT_MENTION: &str = "user_im_message_receive_at";
pub const EVENT_ALL_SINGLE_CHAT: &str = "user_im_message_receive_o2o_all";
pub const EVENT_ALL_GROUP_CHAT: &str = "user_im_message_receive_group_all";
pub const EVENT_FROM_USER: &str = "user_im_message_receive_user";
pub const EVENT_IN_CHAT: &str = "user_im_message_receive_group";
pub const EVENT_REACTION_O2O: &str = "user_im_message_reaction_o2o";
pub const EVENT_REACTION_GROUP: &str = "user_im_message_reaction_group";
pub const EVENT_READ_O2O: &str = "user_im_message_read_o2o";
pub const EVENT_READ_GROUP: &str = "user_im_message_read_group";
pub const EVENT_RECALL_O2O: &str = "user_im_message_recall_o2o";
pub const EVENT_RECALL_GROUP: &str = "user_im_message_recall_group";

const DEFAULT_SOURCE_ID: &str = "open";
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_MIN: Duration = Duration::from_secs(1);
const RECONNECT_MAX: Duration = Duration::from_secs(30);
/// 这么久没收到任何帧就重连（dws 没有，属于加固）。
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// 客户端 WS ping 间隔，用来尽早发现半开连接。
const CLIENT_PING: Duration = Duration::from_secs(60);
const DEDUP_CAPACITY: usize = 8192;
const CLI_VERSION: &str = "unknown";

/// 已解析的监听目标（姓名 / 群名需要先用 resolver 解析成 ID）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListenTarget {
    /// kind=sender：userId（staffId）
    pub user_id: Option<String>,
    /// kind=sender：openDingTalkId
    pub open_dingtalk_id: Option<String>,
    /// kind=group：openConversationId
    pub chat_id: Option<String>,
}

/// 一个 EventKey 的订阅计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub event_key: String,
    pub rule_type: String,
    pub rule_param: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListenPlan {
    pub kind: String,
    pub items: Vec<PlanItem>,
    /// `--query` 关键词过滤，服务端执行。
    pub filter: Option<Value>,
}

fn clean(o: &Option<String>) -> Option<String> {
    o.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// kind + events → 每个 EventKey 的订阅（dws `compileListenIMPlan` + `BuildRuleParam`）。
pub fn compile_plan(
    kind: &str,
    events: &[String],
    target: &ListenTarget,
    query: Option<&str>,
) -> DtResult<ListenPlan> {
    let kind = {
        let k = kind.trim().to_lowercase();
        if k.is_empty() {
            "at-me".to_string()
        } else {
            k
        }
    };
    let mut evs: Vec<String> = Vec::new();
    for e in events {
        let e = e.trim().to_lowercase();
        if !e.is_empty() && !evs.contains(&e) {
            evs.push(e);
        }
    }
    if evs.is_empty() {
        evs.push("message".into());
    }
    let keywords: Vec<String> = query
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if !keywords.is_empty() && evs.iter().any(|e| e != "message") {
        return Err(DtError::validation("query 只支持 message 事件"));
    }
    let user = clean(&target.user_id);
    let open = clean(&target.open_dingtalk_id);
    let chat = clean(&target.chat_id);
    let n_user = user.is_some() as u8 + open.is_some() as u8;
    let n_chat = chat.is_some() as u8;

    type RuleOf = fn(&str) -> &'static str;
    let (mapping, rule_of): (&[(&str, &str)], RuleOf) = match kind.as_str() {
        "at-me" => (&[("message", EVENT_MENTION)], |_| "at"),
        "all-direct" => (&[("message", EVENT_ALL_SINGLE_CHAT)], |_| "all"),
        "all-group" => (&[("message", EVENT_ALL_GROUP_CHAT)], |_| "all"),
        "sender" => (
            &[
                ("message", EVENT_FROM_USER),
                ("reaction", EVENT_REACTION_O2O),
                ("read", EVENT_READ_O2O),
                ("recall", EVENT_RECALL_O2O),
            ],
            |e| {
                if e == "message" {
                    "sender"
                } else {
                    "singleChat"
                }
            },
        ),
        "group" => (
            &[
                ("message", EVENT_IN_CHAT),
                ("reaction", EVENT_REACTION_GROUP),
                ("read", EVENT_READ_GROUP),
                ("recall", EVENT_RECALL_GROUP),
            ],
            |_| "group",
        ),
        _ => {
            return Err(DtError::validation(
                "kind 必须是 at-me、sender、group、all-direct 或 all-group",
            ))
        }
    };
    match kind.as_str() {
        "at-me" | "all-direct" | "all-group" if n_user + n_chat != 0 => {
            return Err(DtError::validation(format!(
                "kind {kind} 不接受用户或群目标"
            )))
        }
        "sender" if n_user != 1 || n_chat != 0 => {
            return Err(DtError::validation(
                "kind sender 必须且只能指定 user_id、open_dingtalk_id 或 user_query 之一",
            ))
        }
        "group" if n_chat != 1 || n_user != 0 => {
            return Err(DtError::validation(
                "kind group 必须且只能指定 chat_id 或 chat_query 之一",
            ))
        }
        _ => {}
    }
    if let Some(c) = &chat {
        if c.contains(',') || c.contains('，') {
            return Err(DtError::validation("chat_id 只能是一个 openConversationId"));
        }
    }
    let mut items = Vec::new();
    for e in &evs {
        let key = mapping
            .iter()
            .find(|(n, _)| n == e)
            .map(|(_, k)| *k)
            .ok_or_else(|| DtError::validation(format!("kind {kind} 不支持 event {e}")))?;
        let rule_type = rule_of(e);
        let mut rp = BTreeMap::new();
        match rule_type {
            "sender" | "singleChat" => {
                if let Some(o) = &open {
                    rp.insert("targetUid".into(), o.clone());
                    rp.insert("targetUidType".into(), "openDingtalkId".into());
                } else if let Some(u) = &user {
                    rp.insert("targetUid".into(), u.clone());
                    rp.insert("targetUidType".into(), "staffId".into());
                }
            }
            "group" => {
                rp.insert(
                    "openConversationId".into(),
                    chat.clone().unwrap_or_default(),
                );
            }
            _ => {}
        }
        if !items.iter().any(|i: &PlanItem| i.event_key == key) {
            items.push(PlanItem {
                event_key: key.to_string(),
                rule_type: rule_type.to_string(),
                rule_param: rp,
            });
        }
    }
    let filter = (!keywords.is_empty()).then(
        || json!({ "field": "payload.body.content", "op": "contains_any", "value": keywords }),
    );
    Ok(ListenPlan {
        kind,
        items,
        filter,
    })
}

/* ------------------------------------------------------------------ */
/* 身份                                                                */
/* ------------------------------------------------------------------ */

/// 个人事件身份（dws `personal.Identity`）。
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub corp_id: String,
    pub user_id: String,
    pub client_id: String,
    pub source_id: String,
}

impl Identity {
    pub fn key(&self) -> String {
        if !self.corp_id.is_empty() && !self.user_id.is_empty() {
            format!(
                "corp_user\0{}\0{}\0{}\0{}",
                self.corp_id, self.user_id, self.client_id, self.source_id
            )
        } else {
            format!(
                "unknown\0{}\0{}\0{}\0{}",
                self.corp_id, self.user_id, self.client_id, self.source_id
            )
        }
    }
}

/// 订阅幂等键。在 dws 的算法里额外混入 `ding-bot`，避免和本机 dws 的同名订阅撞在一起
/// （否则退出时取消订阅会把 dws 的也取消掉）。
pub fn idempotency_key(ident: &Identity, item: &PlanItem, filter: Option<&Value>) -> String {
    let rule = serde_json::to_string(&item.rule_param).unwrap();
    let filt = filter.map(canonical_json).unwrap_or_default();
    let mut h = Sha256::new();
    for (i, part) in [
        ident.key().as_str(),
        item.event_key.as_str(),
        item.rule_type.as_str(),
        rule.as_str(),
        filt.as_str(),
        "ding-bot",
    ]
    .iter()
    .enumerate()
    {
        if i > 0 {
            h.update([0u8]);
        }
        h.update(part.as_bytes());
    }
    format!("dws-cli-{}", hex::encode(&h.finalize()[..8]))
}

/// 键排序的紧凑 JSON（等价 Go `json.Marshal(map)`）。
fn canonical_json(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let b: BTreeMap<&String, Value> = m.iter().map(|(k, v)| (k, sort(v))).collect();
                let mut out = Map::new();
                for (k, v) in b {
                    out.insert(k.clone(), v);
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            o => o.clone(),
        }
    }
    sort(v).to_string()
}

/// `GET {MCP}/cli/clientId`（无鉴权），最多 3 次。
pub async fn fetch_client_id(http: &reqwest::Client, mcp_base: &str) -> DtResult<String> {
    let url = format!("{mcp_base}/cli/clientId");
    let mut last = DtError::network("获取 clientId 失败");
    for attempt in 0..3u64 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(attempt)).await;
        }
        let resp = match http
            .get(&url)
            .header("Accept", "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last = e.into();
                continue;
            }
        };
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if status == 429 || status >= 500 {
            last = DtError::api(format!("获取 clientId: HTTP {status}")).with_status(status);
            continue;
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|_| DtError::api(format!("获取 clientId: HTTP {status}，响应不是 JSON")))?;
        if v.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(DtError::api(format!(
                "获取 clientId 失败: {}",
                v.get("errorMsg")
                    .and_then(Value::as_str)
                    .unwrap_or("success=false")
            ))
            .with_code(
                v.get("errorCode")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ));
        }
        let id = v
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if id.is_empty()
            || id.len() > 1024
            || id
                .chars()
                .any(|c| c == '<' || c == '>' || c.is_whitespace() || c.is_control())
        {
            return Err(DtError::api("获取 clientId: 返回值无效"));
        }
        return Ok(id);
    }
    Err(last)
}

/* ------------------------------------------------------------------ */
/* 控制面 + 取票                                                        */
/* ------------------------------------------------------------------ */

/// 个人事件控制面客户端。
pub struct EventClient {
    session: Arc<Session>,
    http: reqwest::Client,
    ident: Identity,
    mcp_base: String,
}

impl EventClient {
    /// 由当前登录态构造（解析 corp / user / clientId / sourceId）。
    pub async fn new(session: Arc<Session>) -> DtResult<EventClient> {
        let token = session.token().await?;
        let cfg = session.config_dir().to_path_buf();
        let mcp_base = config::mcp_base(&cfg, token.is_intl());
        let http = reqwest::Client::builder()
            .timeout(CONTROL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client");
        let env_client = std::env::var("DWS_CLIENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let client_id = match env_client {
            Some(c) => c,
            None if !token.client_id.is_empty() => token.client_id.clone(),
            None => fetch_client_id(&http, &mcp_base).await?,
        };
        let source_id = std::env::var("DWS_STREAM_SOURCE_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SOURCE_ID.into());
        Ok(EventClient {
            session,
            http,
            ident: Identity {
                corp_id: token.corp_id.trim().to_string(),
                user_id: token.user_id.trim().to_string(),
                client_id,
                source_id,
            },
            mcp_base,
        })
    }

    pub fn identity(&self) -> &Identity {
        &self.ident
    }

    fn control_url(&self, path: &str) -> String {
        let base = std::env::var("DWS_PERSONAL_EVENT_BASE_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}/dws", self.mcp_base));
        format!("{base}{path}")
    }

    fn ticket_url(&self) -> String {
        std::env::var("DWS_STREAM_TICKET_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}/stream/connections/ticket", self.mcp_base))
    }

    async fn control(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, String)],
    ) -> DtResult<Value> {
        let token = self.session.token().await?;
        let mut req = self
            .http
            .request(method, self.control_url(path))
            .header("Authorization", format!("Bearer {}", token.access_token))
            .header("x-user-access-token", &token.access_token)
            .header("X-DWS-Client-Id", &self.ident.client_id)
            .header("X-DWS-Source-Id", &self.ident.source_id)
            .header("X-Cli-Version", CLI_VERSION)
            .header("User-Agent", format!("dws-cli/{CLI_VERSION}"))
            .header("Accept", "application/json");
        if !self.ident.corp_id.is_empty() {
            req = req.header("X-DWS-Corp-Id", &self.ident.corp_id);
        }
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.header("Content-Type", "application/json").json(b);
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16();
        let text = resp.text().await?;
        decode_envelope(path, status, &text)
    }

    /// 创建一个订阅，返回 subscribe_id。
    pub async fn create_subscription(
        &self,
        item: &PlanItem,
        filter: Option<&Value>,
    ) -> DtResult<String> {
        let mut ext = Map::new();
        if let Some(f) = filter {
            ext.insert("filter".into(), f.clone());
        }
        ext.insert(
            "idempotencyKey".into(),
            json!(idempotency_key(&self.ident, item, filter)),
        );
        ext.insert("ruleType".into(), json!(item.rule_type));
        let mut body = Map::new();
        body.insert("clientId".into(), json!(self.ident.client_id));
        if !self.ident.source_id.is_empty() {
            body.insert("sourceId".into(), json!(self.ident.source_id));
        }
        body.insert("eventKey".into(), json!(item.event_key));
        body.insert(
            "filterRule".into(),
            json!(serde_json::to_string(&item.rule_param).unwrap()),
        );
        body.insert("deliveryPref".into(), json!("realtime"));
        body.insert("ext".into(), Value::Object(ext));
        let r = self
            .control(
                reqwest::Method::POST,
                "/subscription/user",
                Some(&Value::Object(body)),
                &[],
            )
            .await?;
        let id = subscription_id(&r);
        if id.is_empty() {
            return Err(DtError::api(format!(
                "创建订阅 {} 没有返回 subscribe_id",
                item.event_key
            )));
        }
        Ok(id)
    }

    /// 取消订阅；NOT_FOUND 视为成功。
    pub async fn cancel_subscription(&self, sub_id: &str) -> DtResult<()> {
        match self
            .control(
                reqwest::Method::POST,
                "/subscription/cancel",
                Some(&json!({ "subId": sub_id })),
                &[],
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(e)
                if matches!(
                    e.code.as_deref(),
                    Some("PERSONAL_EVENT_NOT_FOUND" | "NOT_FOUND")
                ) =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// 当前身份的全部订阅（`GET /event/sublist`，自动翻页）。
    pub async fn list_subscriptions(&self) -> DtResult<Vec<Value>> {
        let mut out = Vec::new();
        for page in 1..=10000u32 {
            let r = self
                .control(
                    reqwest::Method::GET,
                    "/event/sublist",
                    None,
                    &[
                        ("clientId", self.ident.client_id.clone()),
                        ("sourceId", self.ident.source_id.clone()),
                        ("pageSize", "100".into()),
                        ("pageNo", page.to_string()),
                    ],
                )
                .await?;
            let items = r
                .get("items")
                .or_else(|| r.get("list"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let n = items.len();
            out.extend(items.into_iter().map(normalize_subscription));
            let total = r.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            if n == 0 || n < 100 || (total > 0 && out.len() >= total) {
                break;
            }
        }
        Ok(out)
    }

    /// 自建应用事件目录（`GET /event/catalog?sourceType=appEvent`，每页 100，最多 100 页）。
    pub async fn list_catalog(
        &self,
        category: &str,
        keyword: &str,
        producer: &str,
    ) -> DtResult<Vec<Value>> {
        let mut out: Vec<Value> = Vec::new();
        for page in 1..=100u32 {
            let mut q = vec![
                ("pageNo", page.to_string()),
                ("pageSize", "100".to_string()),
                ("sourceType", "appEvent".to_string()),
            ];
            for (k, v) in [
                ("category", category),
                ("keyword", keyword),
                ("producerUnifiedAppId", producer),
            ] {
                if !v.is_empty() {
                    q.push((k, v.to_string()));
                }
            }
            let r = self
                .control(reqwest::Method::GET, "/event/catalog", None, &q)
                .await?;
            let total = r.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            let mut events: Vec<Value> = Vec::new();
            if let Some(Value::Array(cats)) = r.get("categories") {
                for c in cats {
                    let cat = c.get("category").cloned().unwrap_or(Value::Null);
                    for e in c
                        .get("events")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                    {
                        let mut e = e;
                        if e.get("category")
                            .is_none_or(|x| x.as_str().unwrap_or_default().is_empty())
                        {
                            e["category"] = cat.clone();
                        }
                        events.push(e);
                    }
                }
            }
            if events.is_empty() {
                events = match &r {
                    Value::Array(a) => a.clone(),
                    _ => r
                        .get("items")
                        .or_else(|| r.get("list"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                };
            }
            if events.is_empty() {
                if total == 0 || out.len() >= total {
                    break;
                }
                return Err(DtError::api(format!(
                    "catalog pagination incomplete: got {}/{total} events",
                    out.len()
                )));
            }
            for e in events {
                let s = |keys: &[&str]| {
                    keys.iter()
                        .find_map(|k| e.get(*k).and_then(Value::as_str))
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                };
                let key = s(&["eventKey", "event_key"]);
                if key.is_empty() || out.iter().any(|x| x["event_key"] == key) {
                    continue;
                }
                let name = s(&["name"]);
                let desc = s(&["description"]);
                out.push(json!({
                    "event_key": key, "display_name": name, "description": if desc.is_empty() { name.clone() } else { desc },
                    "category": s(&["category"]), "rule_type": "", "status": "remote",
                    "event_source": s(&["eventSource", "event_source"]),
                    "producer_unified_app_id": s(&["producerUnifiedAppId", "producer_unified_app_id"]),
                    "scope": s(&["scope"]), "required_params": null,
                }));
            }
            if total > 0 && out.len() >= total {
                break;
            }
            if r.is_array() {
                break;
            }
        }
        Ok(out)
    }

    /// 取 Stream 票据：返回 (endpoint, ticket)。401 时强制刷新一次。
    pub async fn ticket(&self) -> DtResult<(String, String)> {
        let token = self.session.token().await?;
        match self.ticket_once(&token.access_token).await {
            Err(e) if e.http_status == Some(401) => {
                let t2 = self.session.force_refresh(&token.access_token).await?;
                self.ticket_once(&t2.access_token).await
            }
            r => r,
        }
    }

    async fn ticket_once(&self, at: &str) -> DtResult<(String, String)> {
        let resp = self
            .http
            .post(self.ticket_url())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("x-user-access-token", at)
            .header("Authorization", format!("Bearer {at}"))
            .header("X-DWS-Client-Id", &self.ident.client_id)
            .header("X-DWS-Source-Id", &self.ident.source_id)
            .json(&json!({ "mode": "normal", "sourceId": self.ident.source_id }))
            .send()
            .await?;
        let status = resp.status().as_u16();
        let text = resp.text().await?;
        if !(200..300).contains(&status) {
            let kind = if status == 401 || status == 403 {
                ErrorKind::Auth
            } else {
                ErrorKind::Api
            };
            let snippet: String = text.chars().take(200).collect();
            return Err(
                DtError::new(kind, format!("取 Stream 票据: HTTP {status} {snippet}"))
                    .with_status(status),
            );
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|_| DtError::api("取 Stream 票据: 响应不是 JSON"))?;
        let t = if ["result", "data", "error"]
            .iter()
            .any(|k| v.get(*k).is_some())
        {
            match v.get("result").filter(|r| r.is_object()) {
                Some(r) => r.clone(),
                None => v.get("data").cloned().unwrap_or(Value::Null),
            }
        } else {
            v.clone()
        };
        let endpoint = t
            .get("endpoint")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let ticket = t
            .get("ticket")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if endpoint.is_empty() || ticket.is_empty() {
            let msg = v
                .get("errorMsg")
                .and_then(Value::as_str)
                .or_else(|| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("响应缺少 endpoint 或 ticket");
            return Err(DtError::api(format!("取 Stream 票据失败: {msg}")));
        }
        Ok((endpoint, ticket))
    }
}

/// 控制面响应信封（dws `Client.do`）。
fn decode_envelope(path: &str, status: u16, text: &str) -> DtResult<Value> {
    let parsed: Option<Value> = serde_json::from_str(text.trim()).ok();
    let err_of = |v: &Value| -> (String, String) {
        let e = v.get("error");
        let code = e
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .or_else(|| v.get("errorCode").and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        let msg = e
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .or_else(|| v.get("errorMsg").and_then(Value::as_str))
            .or_else(|| e.and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        (code, msg)
    };
    if !(200..300).contains(&status) {
        let (code, msg) = parsed.as_ref().map(err_of).unwrap_or_default();
        let code = if code.is_empty() {
            format!("HTTP_{status}")
        } else {
            code
        };
        let kind = if status == 401 || status == 403 {
            ErrorKind::Auth
        } else {
            ErrorKind::Api
        };
        return Err(
            DtError::new(kind, format!("事件控制面 {path}: HTTP {status} {msg}"))
                .with_code(code)
                .with_status(status),
        );
    }
    let Some(v) = parsed else {
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        return Err(DtError::api(format!("事件控制面 {path}: 响应不是 JSON")));
    };
    let is_env = ["success", "error", "result", "errorCode", "errorMsg"]
        .iter()
        .any(|k| v.get(*k).is_some());
    if !is_env {
        return Ok(v);
    }
    let success = v.get("success").and_then(Value::as_bool);
    let has_err = v.get("error").is_some_and(|e| !e.is_null())
        || v.get("errorCode").is_some_and(|e| !e.is_null() && e != "");
    if success == Some(false) || (success.is_none() && has_err) {
        let (code, msg) = err_of(&v);
        return Err(DtError::api(format!("事件控制面 {path}: {msg}")).with_code(code));
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

fn subscription_id(r: &Value) -> String {
    match r {
        Value::Array(a) => a
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        Value::String(s) => s.trim().to_string(),
        Value::Object(_) => ["subId", "subscribe_id", "subscribeId"]
            .iter()
            .find_map(|k| r.get(*k).and_then(Value::as_str))
            .unwrap_or_default()
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn normalize_subscription(v: Value) -> Value {
    let s = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| v.get(*k))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let status = match s(&["status"]) {
        Value::Number(n) => json!(match n.as_i64() {
            Some(1) => "active",
            Some(2) => "paused",
            Some(3) => "deleted",
            _ => "unknown",
        }),
        o => o,
    };
    json!({
        "subscribe_id": s(&["subId", "subscribe_id"]),
        "event_key": s(&["eventKey", "event_key"]),
        "rule_type": s(&["ruleType", "rule_type"]),
        "source_id": s(&["sourceId", "source_id"]),
        "status": status,
        "created_at": s(&["gmtCreate", "created_at"]),
    })
}

/* ------------------------------------------------------------------ */
/* 帧 → RawEvent → 扁平记录                                            */
/* ------------------------------------------------------------------ */

/// 收到的一条原始事件（dws `event.RawEvent`）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawEvent {
    pub event_id: String,
    pub event_born_time: i64,
    pub event_type: String,
    pub subscribe_id: String,
    pub rule_type: String,
    pub data: String,
}

impl RawEvent {
    /// 去重键：EventID，否则 `type:born:sha256(data)[:8]`。
    pub fn dedup_key(&self) -> String {
        if !self.event_id.is_empty() {
            return self.event_id.clone();
        }
        let h = Sha256::digest(self.data.as_bytes());
        format!(
            "{}:{}:{}",
            self.event_type,
            self.event_born_time,
            hex::encode(&h[..8])
        )
    }
}

fn header<'a>(h: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(v) = h
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(v);
        }
    }
    for k in keys {
        for (hk, hv) in h {
            if hk.eq_ignore_ascii_case(k) {
                if let Some(v) = hv.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// 大小写不敏感取字段（先精确，再忽略大小写，与 Go encoding/json 一致）。
fn get_ci<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let m = v.as_object()?;
    m.get(key).or_else(|| {
        m.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    })
}

fn parse_data_fields(data: &str) -> Value {
    let mut v: Value = serde_json::from_str(data.trim()).unwrap_or(Value::Null);
    if let Value::String(s) = &v {
        v = serde_json::from_str(s.trim()).unwrap_or(Value::Null);
    }
    v
}

fn data_str(d: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        d.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// DataFrame → RawEvent（dws `rawEventFromDataFrame`）。
pub fn raw_from_frame(frame: &Value) -> RawEvent {
    let empty = Map::new();
    let h = frame
        .get("headers")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let data = frame
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let d = parse_data_fields(&data);
    let s = |o: Option<&str>| o.map(str::to_string);
    let event_id = s(header(h, &["eventId", "event_id"]))
        .or_else(|| data_str(&d, &["eventId", "event_id"]))
        .or_else(|| s(header(h, &["messageId", "MESSAGE_ID"])))
        .unwrap_or_default();
    let born = header(h, &["eventBornTime", "time"])
        .and_then(|x| x.parse::<i64>().ok())
        .filter(|x| *x != 0)
        .or_else(|| {
            frame
                .get("time")
                .and_then(Value::as_i64)
                .filter(|x| *x != 0)
        })
        .unwrap_or(0);
    let event_type = s(header(
        h,
        &[
            "eventType",
            "EVENT_TYPE",
            "event_type",
            "EVENT_KEY",
            "event_key",
            "eventKey",
        ],
    ))
    .or_else(|| s(header(h, &["topic", "TOPIC"]).filter(|t| *t != "*")))
    .or_else(|| data_str(&d, &["eventKey", "event_key"]))
    .or_else(|| {
        d.get("source")
            .and_then(|x| x.get("tag"))
            .and_then(Value::as_str)
            .map(str::to_string)
    })
    .unwrap_or_default();
    let subscribe_id = s(header(
        h,
        &["SUB_ID", "subscribe_id", "subscribeId", "sub_id", "subId"],
    ))
    .or_else(|| data_str(&d, &["subId", "sub_id", "subscribeId", "subscribe_id"]))
    .unwrap_or_default();
    let rule_type = s(header(h, &["RULE_TYPE", "rule_type", "ruleType"]))
        .or_else(|| data_str(&d, &["ruleType", "rule_type"]))
        .or_else(|| {
            d.get("ext")
                .and_then(|e| data_str(e, &["ruleType", "rule_type"]))
        })
        .unwrap_or_default();
    RawEvent {
        event_id,
        event_born_time: born,
        event_type,
        subscribe_id,
        rule_type,
        data,
    }
}

fn s_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn i_of(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn quoted(m: &Value) -> Value {
    json!({
        "message_id": s_of(get_ci(m, "openMessageId")),
        "conversation_id": s_of(get_ci(m, "openConversationId")),
        "sender": s_of(get_ci(m, "sender")),
        "sender_open_dingtalk_id": s_of(get_ci(m, "senderOpenDingTalkId")),
        "content": s_of(get_ci(m, "content")),
        "create_time": s_of(get_ci(m, "createTime")),
    })
}

/// RawEvent → 与 `dws event +listen-im -f ndjson` 相同的扁平记录（dws `personal.ProjectOutput`）。
pub fn project(ev: &RawEvent) -> DtResult<Value> {
    let mut d: Value = Value::String(ev.data.trim().to_string());
    for _ in 0..3 {
        match &d {
            Value::String(s) => match serde_json::from_str::<Value>(s.trim()) {
                Ok(v) => d = v,
                Err(_) => break,
            },
            _ => break,
        }
    }
    if !d.is_object() {
        return Err(DtError::api("事件 data 不是 JSON 对象"));
    }
    let event_type = if ev.event_type.is_empty() {
        s_of(get_ci(&d, "eventKey"))
    } else {
        ev.event_type.clone()
    };
    let event_id = Some(s_of(get_ci(&d, "eventId")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ev.event_id.clone());
    let ts = Some(i_of(get_ci(&d, "occurredAtMs")))
        .filter(|t| *t != 0)
        .unwrap_or(ev.event_born_time);
    let sub = if ev.subscribe_id.is_empty() {
        s_of(get_ci(&d, "subId"))
    } else {
        ev.subscribe_id.clone()
    };
    let payload = get_ci(&d, "payload")
        .filter(|p| p.as_object().is_some_and(|m| !m.is_empty()))
        .ok_or_else(|| DtError::api("事件缺少 payload"))?;
    let body = get_ci(payload, "body")
        .filter(|b| b.as_object().is_some_and(|m| !m.is_empty()))
        .ok_or_else(|| DtError::api("事件缺少 payload.body"))?;
    let event_time = i_of(get_ci(payload, "event_time"));
    let b = |k: &str| s_of(get_ci(body, k));

    let mut out = Map::new();
    out.insert("type".into(), json!(event_type));
    out.insert("event_id".into(), json!(event_id));
    out.insert("timestamp".into(), json!(ts));
    out.insert("subscribe_id".into(), json!(sub));

    if event_type.starts_with("user_im_message_receive_") {
        out.insert("message_id".into(), json!(b("openMessageId")));
        out.insert("conversation_id".into(), json!(b("openConversationId")));
        out.insert("sender".into(), json!(b("sender")));
        out.insert(
            "sender_open_dingtalk_id".into(),
            json!(b("senderOpenDingTalkId")),
        );
        out.insert("content".into(), json!(b("content")));
        out.insert("create_time".into(), json!(b("createTime")));
        out.insert("event_time".into(), json!(event_time));
        if let Some(q) = get_ci(body, "quotedMessage").filter(|q| q.is_object()) {
            out.insert("quoted_message".into(), quoted(q));
        }
        if let Some(Value::Array(f)) = get_ci(body, "forwardMessages") {
            if !f.is_empty() {
                out.insert(
                    "forward_messages".into(),
                    Value::Array(f.iter().filter(|x| x.is_object()).map(quoted).collect()),
                );
            }
        }
    } else if event_type.starts_with("user_im_message_read_") {
        out.insert("message_id".into(), json!(b("openMessageId")));
        out.insert("conversation_id".into(), json!(b("openConversationId")));
        out.insert("reader".into(), json!(b("reader")));
        out.insert(
            "reader_open_dingtalk_id".into(),
            json!(b("readerOpenDingTalkId")),
        );
        out.insert("sender".into(), json!(b("sender")));
        out.insert(
            "sender_open_dingtalk_id".into(),
            json!(b("senderOpenDingTalkId")),
        );
        out.insert("read_time".into(), json!(b("msgReadTime")));
        out.insert("event_time".into(), json!(event_time));
    } else if event_type.starts_with("user_im_message_recall_") {
        out.insert("message_id".into(), json!(b("openMessageId")));
        out.insert("conversation_id".into(), json!(b("openConversationId")));
        out.insert("recaller".into(), json!(b("recaller")));
        out.insert(
            "recaller_open_dingtalk_id".into(),
            json!(b("recallerOpenDingTalkId")),
        );
        out.insert("sender".into(), json!(b("sender")));
        out.insert(
            "sender_open_dingtalk_id".into(),
            json!(b("senderOpenDingTalkId")),
        );
        out.insert("recall_time".into(), json!(b("msgRecallTime")));
        out.insert("event_time".into(), json!(event_time));
    } else if event_type.starts_with("user_im_message_reaction_") {
        out.insert("message_id".into(), json!(b("openSourceMessageId")));
        out.insert("conversation_id".into(), json!(b("openConversationId")));
        out.insert("operator".into(), json!(b("oper")));
        out.insert(
            "operator_open_dingtalk_id".into(),
            json!(s_of(body.get("operOpenDingtalkId"))),
        );
        out.insert("reaction_name".into(), json!(b("emotionName")));
        out.insert("reaction_text".into(), json!(b("emotionText")));
        out.insert("operation_type".into(), json!(b("operateType")));
        out.insert("operation_time".into(), json!(b("operateTime")));
        out.insert("sender".into(), json!(b("sender")));
        out.insert(
            "sender_open_dingtalk_id".into(),
            json!(b("senderOpenDingTalkId")),
        );
        out.insert("event_time".into(), json!(event_time));
    } else {
        out.insert("payload".into(), payload.clone());
    }
    Ok(Value::Object(out))
}

/// 固定容量的去重集合。
pub struct Dedup {
    cap: usize,
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl Dedup {
    pub fn new(cap: usize) -> Dedup {
        Dedup {
            cap: cap.max(1),
            order: VecDeque::new(),
            set: HashSet::new(),
        }
    }

    /// 已见过返回 true；否则记录并返回 false。
    pub fn seen(&mut self, key: &str) -> bool {
        if self.set.contains(key) {
            return true;
        }
        if self.order.len() >= self.cap {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.order.push_back(key.to_string());
        self.set.insert(key.to_string());
        false
    }
}

/* ------------------------------------------------------------------ */
/* WebSocket                                                           */
/* ------------------------------------------------------------------ */

/// 帧处理结果。
#[derive(Debug, PartialEq)]
pub enum FrameAction {
    /// 回复后继续。
    Reply(Value),
    /// 回复，并上报这条事件。
    Event(Value, RawEvent),
    /// 回复后重连（服务端要求）。
    Reconnect(Value),
}

fn frame_reply(code: u16, message_id: &str, message: &str, data: &str) -> Value {
    json!({
        "code": code,
        "headers": { "contentType": "application/json", "messageId": message_id },
        "message": message,
        "data": data,
    })
}

/// 处理一帧文本（dws `handleFrame`）。解析失败返回 None（跳过，不断开）。
pub fn handle_frame(text: &str) -> Option<FrameAction> {
    let f: Value = serde_json::from_str(text).ok()?;
    let empty = Map::new();
    let h = f
        .get("headers")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mid = h
        .get("messageId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let ty = f.get("type").and_then(Value::as_str).unwrap_or_default();
    if ty.eq_ignore_ascii_case("SYSTEM") {
        let topic = h.get("topic").and_then(Value::as_str).unwrap_or_default();
        let data = f.get("data").and_then(Value::as_str).unwrap_or_default();
        return Some(match topic {
            "ping" => FrameAction::Reply(frame_reply(200, mid, "ok", data)),
            "disconnect" => FrameAction::Reconnect(frame_reply(200, mid, "", "")),
            _ => FrameAction::Reply(frame_reply(404, mid, "", "")),
        });
    }
    let raw = raw_from_frame(&f);
    Some(FrameAction::Event(
        frame_reply(
            200,
            mid,
            "",
            "{\"status\":\"SUCCESS\",\"message\":\"success\"}",
        ),
        raw,
    ))
}

fn endpoint_with_ticket(endpoint: &str, ticket: &str) -> DtResult<String> {
    let mut u =
        url::Url::parse(endpoint).map_err(|_| DtError::api("Stream endpoint 不是合法 URL"))?;
    if !matches!(u.scheme(), "ws" | "wss") || u.host_str().is_none_or(str::is_empty) {
        return Err(DtError::api("Stream endpoint 必须是 ws/wss"));
    }
    if !u.query_pairs().any(|(k, _)| k == "ticket") {
        u.query_pairs_mut().append_pair("ticket", ticket);
    }
    Ok(u.to_string())
}

/// 流状态通知。
#[derive(Debug, Clone)]
pub enum StreamState {
    Connected,
    Reconnecting {
        reason: String,
        delay: Duration,
    },
    /// 不可重试的错误（票据 4xx 等）。上层决定是否再试。
    Fatal(String),
}

/// 连接一次并读到断开为止。返回 (是否处理过帧, 错误)。
async fn run_connection(
    client: &EventClient,
    events: &mpsc::UnboundedSender<RawEvent>,
    states: &mpsc::UnboundedSender<StreamState>,
    stop: &mut watch::Receiver<bool>,
) -> (bool, DtError) {
    let (endpoint, ticket) = match client.ticket().await {
        Ok(x) => x,
        Err(e) => return (false, e),
    };
    let url = match endpoint_with_ticket(&endpoint, &ticket) {
        Ok(u) => u,
        Err(e) => return (false, e),
    };
    let ws = match tokio::time::timeout(
        Duration::from_secs(20),
        tokio_tungstenite::connect_async(url),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => {
            return (
                false,
                DtError::network(format!("连接 Stream 失败: {}", redact_ws(&e.to_string()))),
            )
        }
        Err(_) => return (false, DtError::network("连接 Stream 超时")),
    };
    let _ = states.send(StreamState::Connected);
    let (mut sink, mut stream) = ws.split();
    let mut handled = false;
    let mut ping = tokio::time::interval(CLIENT_PING);
    ping.tick().await;
    loop {
        let next = tokio::select! {
            _ = stop.changed() => {
                let _ = sink.send(WsMessage::Close(None)).await;
                return (handled, DtError::network("stopped"));
            }
            _ = ping.tick() => {
                if sink.send(WsMessage::Ping(Vec::new())).await.is_err() {
                    return (handled, DtError::network("发送 ping 失败"));
                }
                continue;
            }
            r = tokio::time::timeout(IDLE_TIMEOUT, stream.next()) => r,
        };
        let msg = match next {
            Err(_) => return (handled, DtError::network("Stream 长时间无数据")),
            Ok(None) => return (handled, DtError::network("Stream 连接已关闭")),
            Ok(Some(Err(e))) => {
                return (
                    handled,
                    DtError::network(format!("Stream 读取失败: {}", redact_ws(&e.to_string()))),
                )
            }
            Ok(Some(Ok(m))) => m,
        };
        let text = match msg {
            WsMessage::Text(t) => t,
            WsMessage::Close(_) => return (handled, DtError::network("服务端关闭了 Stream")),
            _ => continue,
        };
        let Some(action) = handle_frame(&text) else {
            continue;
        };
        handled = true;
        let (reply, reconnect) = match action {
            FrameAction::Reply(r) => (r, false),
            FrameAction::Reconnect(r) => (r, true),
            FrameAction::Event(r, raw) => {
                let _ = events.send(raw);
                (r, false)
            }
        };
        if sink.send(WsMessage::Text(reply.to_string())).await.is_err() {
            return (handled, DtError::network("回复 ACK 失败"));
        }
        if reconnect {
            let _ = sink.send(WsMessage::Close(None)).await;
            return (handled, DtError::network("服务端要求重连"));
        }
    }
}

fn redact_ws(s: &str) -> String {
    match s.find("ticket=") {
        Some(i) => format!("{}ticket=<redacted>", &s[..i]),
        None => s.to_string(),
    }
}

fn retryable(e: &DtError) -> bool {
    match e.kind {
        ErrorKind::Network => true,
        ErrorKind::Api => e
            .http_status
            .is_none_or(|s| s == 408 || s == 429 || s >= 500),
        _ => false,
    }
}

/// 长连接循环：断线指数退避重连（1s → 30s），每次重连重新取票。`stop` 置 true 时退出。
pub async fn run_stream(
    client: Arc<EventClient>,
    events: mpsc::UnboundedSender<RawEvent>,
    states: mpsc::UnboundedSender<StreamState>,
    mut stop: watch::Receiver<bool>,
) {
    let mut backoff = RECONNECT_MIN;
    loop {
        if *stop.borrow() {
            return;
        }
        let (handled, err) = run_connection(&client, &events, &states, &mut stop).await;
        if *stop.borrow() {
            return;
        }
        if handled {
            backoff = RECONNECT_MIN;
        }
        let delay = if retryable(&err) {
            let _ = states.send(StreamState::Reconnecting {
                reason: err.to_string(),
                delay: backoff,
            });
            backoff
        } else {
            let _ = states.send(StreamState::Fatal(err.to_string()));
            Duration::from_secs(60)
        };
        tokio::select! {
            _ = stop.changed() => return,
            _ = tokio::time::sleep(delay) => {}
        }
        backoff = if backoff >= RECONNECT_MAX || backoff > RECONNECT_MAX / 2 {
            RECONNECT_MAX
        } else {
            backoff * 2
        };
    }
}

/* ------------------------------------------------------------------ */
/* EventHub：一条连接 + 多个订阅                                        */
/* ------------------------------------------------------------------ */

/// Hub 输出。
#[derive(Debug, Clone)]
pub enum HubEvent {
    /// 一条路由到某个监听的扁平记录。
    Record {
        listener: u64,
        kind: String,
        record: Value,
    },
    State(StreamState),
    Warn(String),
}

#[derive(Debug, Clone)]
struct Route {
    listener: u64,
    kind: String,
    event_key: String,
}

/// 一个身份共用一条 Stream 连接；每个监听（ListenSpec）往里加自己的订阅。
pub struct EventHub {
    client: Arc<EventClient>,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    out: mpsc::UnboundedSender<HubEvent>,
    stop_tx: watch::Sender<bool>,
    started: Mutex<bool>,
    state_file: Option<PathBuf>,
}

impl EventHub {
    /// `state_file`：记录本进程创建的订阅，下次启动时先取消上次异常退出遗留的订阅。
    pub fn new(
        client: Arc<EventClient>,
        state_file: Option<PathBuf>,
    ) -> (Arc<EventHub>, mpsc::UnboundedReceiver<HubEvent>) {
        let (out, rx) = mpsc::unbounded_channel();
        let (stop_tx, _) = watch::channel(false);
        (
            Arc::new(EventHub {
                client,
                routes: Arc::new(Mutex::new(HashMap::new())),
                out,
                stop_tx,
                started: Mutex::new(false),
                state_file,
            }),
            rx,
        )
    }

    pub fn client(&self) -> &Arc<EventClient> {
        &self.client
    }

    /// 取消上次遗留的订阅（读 state_file）。
    pub async fn cleanup_leftovers(&self) {
        let Some(f) = &self.state_file else { return };
        let ids: Vec<String> = std::fs::read_to_string(f)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for id in ids.iter().rev() {
            if let Err(e) = self.client.cancel_subscription(id).await {
                let _ = self
                    .out
                    .send(HubEvent::Warn(format!("清理遗留订阅 {id} 失败: {e}")));
            }
        }
        self.persist();
    }

    fn persist(&self) {
        let Some(f) = &self.state_file else { return };
        let ids: Vec<String> = self.routes.lock().unwrap().keys().cloned().collect();
        if ids.is_empty() {
            let _ = std::fs::remove_file(f);
        } else {
            let _ = std::fs::write(f, serde_json::to_string(&ids).unwrap());
        }
    }

    /// 启动连接和消费任务（只执行一次）。需在 tokio 运行时内调用。
    pub fn start(self: &Arc<Self>) {
        let mut started = self.started.lock().unwrap();
        if *started {
            return;
        }
        *started = true;
        let (etx, mut erx) = mpsc::unbounded_channel::<RawEvent>();
        let (stx, mut srx) = mpsc::unbounded_channel::<StreamState>();
        tokio::spawn(run_stream(
            self.client.clone(),
            etx,
            stx,
            self.stop_tx.subscribe(),
        ));
        let out = self.out.clone();
        tokio::spawn(async move {
            while let Some(s) = srx.recv().await {
                let _ = out.send(HubEvent::State(s));
            }
        });
        let out = self.out.clone();
        let routes = self.routes.clone();
        tokio::spawn(async move {
            let mut dedup = Dedup::new(
                std::env::var("DWS_EVENT_DEDUP_LRU")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(DEDUP_CAPACITY),
            );
            while let Some(raw) = erx.recv().await {
                if dedup.seen(&raw.dedup_key()) {
                    continue;
                }
                let route = {
                    let r = routes.lock().unwrap();
                    if raw.subscribe_id.is_empty() {
                        r.values().find(|x| x.event_key == raw.event_type).cloned()
                    } else {
                        r.get(&raw.subscribe_id)
                            .filter(|x| raw.event_type.is_empty() || x.event_key == raw.event_type)
                            .cloned()
                    }
                };
                let Some(route) = route else { continue };
                match project(&raw) {
                    Ok(record) => {
                        let _ = out.send(HubEvent::Record {
                            listener: route.listener,
                            kind: route.kind,
                            record,
                        });
                    }
                    Err(e) => {
                        let _ = out.send(HubEvent::Warn(format!(
                            "事件投影失败 event_id={} type={}: {e}",
                            raw.event_id, raw.event_type
                        )));
                    }
                }
            }
        });
    }

    /// 为一个监听创建订阅。任何一个失败都会逆序回滚已创建的。
    pub async fn subscribe(&self, listener: u64, plan: &ListenPlan) -> DtResult<Vec<String>> {
        let mut created: Vec<String> = Vec::new();
        for item in &plan.items {
            match self
                .client
                .create_subscription(item, plan.filter.as_ref())
                .await
            {
                Ok(id) => {
                    if created.contains(&id) {
                        continue;
                    }
                    self.routes.lock().unwrap().insert(
                        id.clone(),
                        Route {
                            listener,
                            kind: plan.kind.clone(),
                            event_key: item.event_key.clone(),
                        },
                    );
                    created.push(id);
                    self.persist();
                }
                Err(e) => {
                    for id in created.iter().rev() {
                        self.routes.lock().unwrap().remove(id);
                        let _ = self.client.cancel_subscription(id).await;
                    }
                    self.persist();
                    return Err(e);
                }
            }
        }
        Ok(created)
    }

    /// 取消一个监听的全部订阅。
    pub async fn unsubscribe(&self, listener: u64) {
        let ids: Vec<String> = {
            let r = self.routes.lock().unwrap();
            r.iter()
                .filter(|(_, v)| v.listener == listener)
                .map(|(k, _)| k.clone())
                .collect()
        };
        self.cancel_ids(ids).await;
    }

    async fn cancel_ids(&self, ids: Vec<String>) {
        for id in ids.iter().rev() {
            let r =
                tokio::time::timeout(CONTROL_TIMEOUT, self.client.cancel_subscription(id)).await;
            match r {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let _ = self
                        .out
                        .send(HubEvent::Warn(format!("取消订阅 {id} 失败: {e}")));
                }
                Err(_) => {
                    let _ = self.out.send(HubEvent::Warn(format!("取消订阅 {id} 超时")));
                }
            }
            self.routes.lock().unwrap().remove(id);
        }
        self.persist();
    }

    /// 断开连接并取消全部订阅。
    pub async fn shutdown(&self) {
        let _ = self.stop_tx.send(true);
        let ids: Vec<String> = self.routes.lock().unwrap().keys().cloned().collect();
        self.cancel_ids(ids).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_all_direct() {
        let p = compile_plan(
            "all-direct",
            &["message".into()],
            &ListenTarget::default(),
            None,
        )
        .unwrap();
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].event_key, EVENT_ALL_SINGLE_CHAT);
        assert_eq!(p.items[0].rule_type, "all");
        assert_eq!(serde_json::to_string(&p.items[0].rule_param).unwrap(), "{}");
        assert!(compile_plan(
            "all-direct",
            &["reaction".into()],
            &ListenTarget::default(),
            None
        )
        .is_err());
    }

    #[test]
    fn plan_sender_and_group() {
        let t = ListenTarget {
            user_id: Some("007".into()),
            ..Default::default()
        };
        let p = compile_plan("sender", &["message".into(), "recall".into()], &t, None).unwrap();
        assert_eq!(p.items[0].rule_type, "sender");
        assert_eq!(p.items[1].event_key, EVENT_RECALL_O2O);
        assert_eq!(p.items[1].rule_type, "singleChat");
        assert_eq!(
            serde_json::to_string(&p.items[0].rule_param).unwrap(),
            r#"{"targetUid":"007","targetUidType":"staffId"}"#
        );
        let g = ListenTarget {
            chat_id: Some("cid1".into()),
            ..Default::default()
        };
        let p = compile_plan("group", &[], &g, Some("a, b")).unwrap();
        assert_eq!(p.items[0].event_key, EVENT_IN_CHAT);
        assert_eq!(p.filter.unwrap()["value"], json!(["a", "b"]));
        assert!(compile_plan("group", &[], &ListenTarget::default(), None).is_err());
        assert!(compile_plan("at-me", &[], &g, None).is_err());
    }

    #[test]
    fn idem_key_shape() {
        let ident = Identity {
            corp_id: "c".into(),
            user_id: "u".into(),
            client_id: "cl".into(),
            source_id: "open".into(),
        };
        let p = compile_plan("all-direct", &[], &ListenTarget::default(), None).unwrap();
        let k = idempotency_key(&ident, &p.items[0], None);
        assert!(k.starts_with("dws-cli-"));
        assert_eq!(k.len(), "dws-cli-".len() + 16);
        assert_eq!(k, idempotency_key(&ident, &p.items[0], None));
    }

    #[test]
    fn frames() {
        let ping = r#"{"specVersion":"1.0","type":"SYSTEM","headers":{"topic":"ping","messageId":"m1"},"data":"{\"opaque\":1}"}"#;
        assert_eq!(
            handle_frame(ping).unwrap(),
            FrameAction::Reply(
                json!({"code":200,"headers":{"contentType":"application/json","messageId":"m1"},"message":"ok","data":"{\"opaque\":1}"})
            )
        );
        let disc =
            r#"{"type":"SYSTEM","headers":{"topic":"disconnect","messageId":"m2"},"data":""}"#;
        assert!(matches!(
            handle_frame(disc).unwrap(),
            FrameAction::Reconnect(_)
        ));
        let other = r#"{"type":"SYSTEM","headers":{"topic":"x","messageId":"m3"},"data":""}"#;
        match handle_frame(other).unwrap() {
            FrameAction::Reply(r) => assert_eq!(r["code"], 404),
            o => panic!("{o:?}"),
        }
        assert!(handle_frame("not json").is_none());
    }

    #[test]
    fn event_frame_and_projection() {
        let data = json!({
            "eventId": "data-event", "eventKey": EVENT_MENTION, "occurredAtMs": 1783483236995u64, "subId": "data-sub",
            "payload": { "body": {
                "createTime": "2026-07-08 12:00:35", "sender": "测试用户甲", "openMessageId": "msg-1",
                "senderOpenDingTalkId": "open-user-1", "openConversationId": "cid-1", "content": "在吗",
                "quotedMessage": { "openMessageId": "q1", "content": "原文" }
            }, "event_time": 1783483235983u64 }
        });
        let frame = json!({
            "specVersion": "1.0", "type": "EVENT",
            "headers": { "messageId": "fm1", "SUB_ID": "sub-h", "EVENT_TYPE": EVENT_MENTION, "time": "1783483236000" },
            "data": data.to_string()
        });
        let a = handle_frame(&frame.to_string()).unwrap();
        let FrameAction::Event(reply, raw) = a else {
            panic!()
        };
        assert_eq!(
            reply["data"],
            "{\"status\":\"SUCCESS\",\"message\":\"success\"}"
        );
        assert_eq!(raw.subscribe_id, "sub-h");
        assert_eq!(raw.event_type, EVENT_MENTION);
        assert_eq!(raw.event_id, "data-event");
        let rec = project(&raw).unwrap();
        let keys: Vec<&String> = rec.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "type",
                "event_id",
                "timestamp",
                "subscribe_id",
                "message_id",
                "conversation_id",
                "sender",
                "sender_open_dingtalk_id",
                "content",
                "create_time",
                "event_time",
                "quoted_message"
            ]
        );
        assert_eq!(rec["content"], "在吗");
        assert_eq!(rec["timestamp"], 1783483236995u64);
        assert_eq!(rec["event_time"], 1783483235983u64);
        assert_eq!(rec["quoted_message"]["message_id"], "q1");
        assert_eq!(rec["quoted_message"]["sender"], "");
    }

    #[test]
    fn reaction_projection() {
        let raw = RawEvent {
            event_type: EVENT_REACTION_GROUP.into(),
            subscribe_id: "s".into(),
            data: json!({ "eventId": "e", "payload": { "body": {
                "openSourceMessageId": "m", "oper": "张三", "operOpenDingtalkId": "Dop",
                "emotionName": "赞", "operateType": "add", "senderOpenDingTalkId": "Dsrc"
            }}})
            .to_string(),
            ..Default::default()
        };
        let r = project(&raw).unwrap();
        assert_eq!(r["message_id"], "m");
        assert_eq!(r["operator_open_dingtalk_id"], "Dop");
        assert_eq!(r["reaction_name"], "赞");
        assert_eq!(r["sender_open_dingtalk_id"], "Dsrc");
        assert!(project(&RawEvent {
            data: "{}".into(),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn envelope_and_ids() {
        assert_eq!(
            subscription_id(
                &decode_envelope("/x", 200, r#"{"success":true,"result":["s1"]}"#).unwrap()
            ),
            "s1"
        );
        assert_eq!(
            subscription_id(
                &decode_envelope("/x", 200, r#"{"success":true,"result":{"subId":"s2"}}"#).unwrap()
            ),
            "s2"
        );
        let e = decode_envelope(
            "/x",
            200,
            r#"{"success":false,"errorCode":"NOT_FOUND","errorMsg":"gone"}"#,
        )
        .unwrap_err();
        assert_eq!(e.code.as_deref(), Some("NOT_FOUND"));
        let e = decode_envelope("/x", 401, "").unwrap_err();
        assert_eq!(e.code.as_deref(), Some("HTTP_401"));
        assert_eq!(e.kind, ErrorKind::Auth);
    }

    #[test]
    fn ticket_url() {
        assert_eq!(
            endpoint_with_ticket("wss://s.example.com/connect?x=1", "t k").unwrap(),
            "wss://s.example.com/connect?x=1&ticket=t+k"
        );
        assert!(endpoint_with_ticket("https://x/", "t").is_err());
    }

    #[test]
    fn dedup() {
        let mut d = Dedup::new(2);
        assert!(!d.seen("a"));
        assert!(d.seen("a"));
        assert!(!d.seen("b"));
        assert!(!d.seen("c"));
        assert!(!d.seen("a"));
    }
}
