//! 钉钉 Workspace CLI（dws）核心能力的原生 Rust 移植。
//!
//! | 模块 | 对应 dws 源码 |
//! |---|---|
//! | [`config`] | `internal/app/config.go`、`pkg/config`、`internal/syncdata/endpoints.go` |
//! | [`keychain`] | `internal/keychain/keychain_windows.go`（DPAPI + HKCU 注册表） |
//! | [`auth`] | `internal/auth`（token 读取 / 刷新 / 写回、profiles.json、.data.lock） |
//! | [`login`] | `internal/auth/oauth_provider.go`、`device_flow.go` |
//! | [`mcp`] | `internal/transport/client.go`、`internal/app/runner.go`、`internal/helpers` |
//! | [`resolver`] | `internal/shortcut/targetresolver` |
//! | [`chat`] | `internal/shortcut/chat`、`internal/shortcut/smart`、`internal/helpers/chat.go` |
//! | [`event`] | `internal/app/event_*`、`internal/event/{personal,source,dedup}` |
//!
//! 与 dws 共用 `%USERPROFILE%\.dws` 和注册表里的登录态：用 dws 登录过可以直接用，反之亦然。

pub mod auth;
pub mod chat;
pub mod chatmsg;
pub mod config;
pub mod error;
pub mod event;
pub mod files;
pub mod keychain;
pub mod login;
pub mod mcp;
pub mod registry;
pub mod resolver;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

pub use error::{DtError, DtResult, ErrorKind};

/// 工具调用返回的 Future。
pub type ToolFuture = Pin<Box<dyn Future<Output = DtResult<Value>> + Send + 'static>>;

/// 能执行 MCP 工具调用的对象。默认实现是 [`mcp::McpClient`]；测试可以替换成假的。
pub trait ToolCaller: Send + Sync {
    fn call(&self, product: &str, tool: &str, args: Value) -> ToolFuture;
}

impl ToolCaller for mcp::McpClient {
    fn call(&self, product: &str, tool: &str, args: Value) -> ToolFuture {
        let me = self.clone();
        let (p, t) = (product.to_string(), tool.to_string());
        Box::pin(async move { me.call_tool(&p, &t, args).await })
    }
}

impl<F> ToolCaller for F
where
    F: Fn(&str, &str, Value) -> ToolFuture + Send + Sync,
{
    fn call(&self, product: &str, tool: &str, args: Value) -> ToolFuture {
        self(product, tool, args)
    }
}

/// 当前登录用户。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Whoami {
    pub corp_id: String,
    pub corp_name: String,
    pub user_id: String,
    pub user_name: String,
}

/// `get_current_user_profile` → (userId, userName, corpName)，多组织时取 corpId 匹配的那条。
pub fn profile_from_response(v: &Value, corp_id: &str) -> (String, String, String) {
    let rows: Vec<&Value> = match v.get("result") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(o @ Value::Object(_)) => vec![o],
        _ => vec![v],
    };
    let pick = rows
        .iter()
        .map(|r| r.get("orgEmployeeModel").unwrap_or(r))
        .find(|m| corp_id.is_empty() || m.get("corpId").and_then(Value::as_str) == Some(corp_id))
        .or_else(|| rows.first().map(|r| r.get("orgEmployeeModel").unwrap_or(r)));
    let Some(m) = pick else {
        return Default::default();
    };
    let s = |keys: &[&str]| resolver::str_field(m, keys);
    (
        s(&["userId", "userid", "orgUserId", "staffId"]),
        s(&["orgUserName", "name", "userName"]),
        s(&["orgName", "corpName"]),
    )
}

/// 一个登录身份下的钉钉客户端：登录态 + MCP 调用。
#[derive(Clone)]
pub struct DingTalk {
    session: Arc<auth::Session>,
    mcp: mcp::McpClient,
}

impl DingTalk {
    /// `config_dir` 为 None 时用 dws 默认目录；`profile` 同 `dws --profile`。
    pub fn new(
        config_dir: Option<PathBuf>,
        profile: Option<String>,
        timeout: Duration,
    ) -> DingTalk {
        let cfg = config_dir.unwrap_or_else(config::default_config_dir);
        let session = Arc::new(auth::Session::new(cfg, profile));
        let mcp = mcp::McpClient::new(session.clone(), timeout);
        DingTalk { session, mcp }
    }

    pub fn session(&self) -> &Arc<auth::Session> {
        &self.session
    }

    pub fn mcp(&self) -> &mcp::McpClient {
        &self.mcp
    }

    /// 任意 MCP 工具调用（`product` 见 [`config::ENDPOINTS`]）。
    pub async fn call_tool(&self, product: &str, tool: &str, args: Value) -> DtResult<Value> {
        self.mcp.call_tool(product, tool, args).await
    }

    /// 当前用户（本地登录态为主，缺失时查 `contact/get_current_user_profile`）。
    pub async fn whoami(&self) -> DtResult<Whoami> {
        let t = self.session.token().await?;
        let mut w = Whoami {
            corp_id: t.corp_id.clone(),
            corp_name: t.corp_name.clone(),
            user_id: t.user_id.clone(),
            user_name: t.user_name.clone(),
        };
        if w.user_id.is_empty() || w.user_name.is_empty() {
            if let Ok(v) = self
                .call_tool("contact", "get_current_user_profile", Value::Null)
                .await
            {
                let (u, n, c) = profile_from_response(&v, &t.corp_id);
                if w.user_id.is_empty() {
                    w.user_id = u;
                }
                if w.user_name.is_empty() {
                    w.user_name = n;
                }
                if w.corp_name.is_empty() {
                    w.corp_name = c;
                }
            }
        }
        Ok(w)
    }

    /// 本人 openDingTalkId：先按 userId 搜通讯录，再按姓名搜，取 userId 精确相等的那一行。
    pub async fn self_open_dingtalk_id(&self, me: &Whoami) -> DtResult<String> {
        if me.user_id.is_empty() {
            return Err(DtError::resolution("不知道本人 userId"));
        }
        let mut last = DtError::resolution("通讯录里找不到本人");
        for kw in [me.user_id.as_str(), me.user_name.as_str()] {
            if kw.trim().is_empty() {
                continue;
            }
            match self
                .call_tool(
                    "contact",
                    "search_contact_by_key_word",
                    json!({ "keyword": kw }),
                )
                .await
            {
                Ok(v) => {
                    let hit = resolver::extract_users(&v)
                        .into_iter()
                        .find(|u| u.user_id == me.user_id && !u.open_dingtalk_id.is_empty());
                    if let Some(u) = hit {
                        return Ok(u.open_dingtalk_id);
                    }
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_pick() {
        let v = json!({ "result": [
            { "orgEmployeeModel": { "corpId": "a", "orgName": "A", "userId": "1", "orgUserName": "甲" } },
            { "orgEmployeeModel": { "corpId": "b", "orgName": "B", "userid": "2", "name": "乙" } }
        ]});
        assert_eq!(
            profile_from_response(&v, "b"),
            ("2".into(), "乙".into(), "B".into())
        );
        assert_eq!(profile_from_response(&v, "").0, "1");
        assert_eq!(
            profile_from_response(&json!({ "result": { "userId": "9" } }), "").0,
            "9"
        );
    }
}
