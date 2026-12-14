//! 姓名 / 群名 → 稳定 ID 的唯一解析。
//!
//! 移植自 dws `internal/shortcut/targetresolver/resolver.go`：重名、没找到、候选不完整都报错，
//! 绝不默认选第一个。

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

use super::error::{DtError, DtResult};
use super::ToolCaller;

/// 通讯录搜索一次最多返回 20 条，满额且无结束标记时无法证明唯一。
const USER_SEARCH_LIMIT: usize = 20;
const CHAT_PAGE_SIZE: u64 = 50;
const CHAT_PAGE_LIMIT: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct User {
    pub user_id: String,
    pub open_dingtalk_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chat {
    pub open_conversation_id: String,
    pub name: String,
}

/// 只校验格式的 openDingTalkId 判定（`D` + 转义后的标准 base64，密文长度是 8 的倍数）。
pub fn looks_like_open_dingtalk_id(value: &str) -> bool {
    let v = value.trim();
    let Some(rest) = v.strip_prefix('D') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let mut decoded = String::with_capacity(rest.len());
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c != b'i' {
            if !c.is_ascii_alphanumeric() {
                return false;
            }
            decoded.push(c as char);
            i += 1;
            continue;
        }
        if i + 1 >= b.len() {
            return false;
        }
        decoded.push(match b[i + 1] {
            b'i' => 'i',
            b'P' => '+',
            b'S' => '/',
            b'E' => '=',
            _ => return false,
        });
        i += 2;
    }
    let Ok(cipher) = STANDARD.decode(decoded.as_bytes()) else {
        return false;
    };
    if cipher.is_empty() || cipher.len() % 8 != 0 {
        return false;
    }
    escape_d(&STANDARD.encode(&cipher)) == rest
}

fn escape_d(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'i' => o.push_str("ii"),
            '+' => o.push_str("iP"),
            '/' => o.push_str("iS"),
            '=' => o.push_str("iE"),
            c => o.push(c),
        }
    }
    o
}

/// openConversationId 启发式判定：`cid` 开头、长度 ≥ 12、只含 ASCII 字母数字和 `_+-=/`。
pub fn looks_like_conversation_id(value: &str) -> bool {
    let v = value.trim();
    v.len() >= 12
        && v.to_ascii_lowercase().starts_with("cid")
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_+-=/".contains(c))
}

/// 在 data / data.result / data.data 里找第一个存在的数组字段。
pub fn first_list<'a>(data: &'a Value, keys: &[&str]) -> Option<&'a Vec<Value>> {
    if let Some(a) = data.as_array() {
        return Some(a);
    }
    let mut scopes = vec![data];
    for w in ["result", "data"] {
        if let Some(n) = data.get(w).filter(|v| v.is_object()) {
            scopes.push(n);
        }
    }
    for s in scopes {
        for k in keys {
            if let Some(Value::Array(a)) = s.get(*k) {
                return Some(a);
            }
        }
    }
    None
}

pub fn str_field(row: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| {
            row.get(*k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
        .to_string()
}

/// 递归找第一个非空标量字段（字符串或数字）。
pub fn find_scalar(v: &Value, keys: &[&str], depth: u8) -> Option<String> {
    if depth > 6 {
        return None;
    }
    match v {
        Value::Object(m) => {
            for k in keys {
                match m.get(*k) {
                    Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.trim().into()),
                    Some(Value::Number(n)) => return Some(n.to_string()),
                    _ => {}
                }
            }
            m.values().find_map(|c| find_scalar(c, keys, depth + 1))
        }
        Value::Array(a) => a.iter().find_map(|c| find_scalar(c, keys, depth + 1)),
        _ => None,
    }
}

pub fn extract_users(data: &Value) -> Vec<User> {
    let Some(raw) = first_list(data, &["result", "items", "users", "list"]) else {
        return vec![];
    };
    let mut out: Vec<User> = Vec::new();
    for row in raw {
        if !row.is_object() {
            continue;
        }
        let mut user_id = str_field(row, &["userId", "orgUserId"]);
        let mut open_id = str_field(row, &["openDingTalkId", "openDingtalkId"]);
        let mut name = str_field(
            row,
            &[
                "name",
                "nick",
                "showName",
                "flowerName",
                "staffName",
                "userName",
                "author",
                "title",
            ],
        );
        if let Some(meta) = row.get("meta").filter(|m| m.is_object()) {
            if user_id.is_empty() {
                user_id = str_field(meta, &["userId", "orgUserId", "staffId"]);
            }
            if open_id.is_empty() {
                open_id = str_field(meta, &["openDingTalkId", "openDingtalkId"]);
            }
            let mn = str_field(meta, &["name", "nick"]);
            if !mn.is_empty() {
                name = mn;
            }
        }
        if user_id.is_empty() && open_id.is_empty() {
            continue;
        }
        let dup = out.iter().any(|u| {
            (!user_id.is_empty() && u.user_id == user_id)
                || (!open_id.is_empty() && u.open_dingtalk_id == open_id)
        });
        if !dup {
            out.push(User {
                user_id,
                open_dingtalk_id: open_id,
                name,
            });
        }
    }
    out
}

pub fn extract_chats(data: &Value) -> Vec<Chat> {
    let Some(raw) = first_list(data, &["result", "items", "groups", "list"]) else {
        return vec![];
    };
    let mut out: Vec<Chat> = Vec::new();
    for row in raw {
        let id = str_field(row, &["openConversationId", "openconversationId", "id"]);
        if id.is_empty() || out.iter().any(|c| c.open_conversation_id == id) {
            continue;
        }
        out.push(Chat {
            open_conversation_id: id,
            name: str_field(row, &["title", "name", "conversationName"]),
        });
    }
    out
}

struct Page {
    has_more: Option<bool>,
    next_cursor: String,
}

fn pagination(data: &Value) -> Page {
    let mut scopes = vec![data];
    for w in ["result", "data"] {
        if let Some(n) = data.get(w).filter(|v| v.is_object()) {
            scopes.push(n);
        }
    }
    let mut p = Page {
        has_more: None,
        next_cursor: String::new(),
    };
    for s in scopes {
        if p.has_more.is_none() {
            p.has_more = ["hasMore", "has_more"]
                .iter()
                .find_map(|k| s.get(*k).and_then(Value::as_bool));
        }
        if p.next_cursor.is_empty() {
            for k in ["nextCursor", "next_cursor", "nextToken", "next_token"] {
                match s.get(k) {
                    Some(Value::String(x)) if !x.trim().is_empty() => {
                        p.next_cursor = x.trim().into();
                        break;
                    }
                    Some(Value::Number(n)) => {
                        p.next_cursor = n.to_string();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    p
}

fn labels_users(us: &[User]) -> String {
    us.iter()
        .map(|u| {
            let id = if u.user_id.is_empty() {
                &u.open_dingtalk_id
            } else {
                &u.user_id
            };
            format!("{}({id})", u.name)
        })
        .collect::<Vec<_>>()
        .join("、")
}

fn labels_chats(cs: &[Chat]) -> String {
    cs.iter()
        .map(|c| {
            let n = if c.name.is_empty() {
                "(未命名群)"
            } else {
                &c.name
            };
            format!("{n}({})", c.open_conversation_id)
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// 需要的身份字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Any,
    UserId,
    OpenDingTalkId,
}

fn filter_need(us: Vec<User>, need: Need) -> Vec<User> {
    us.into_iter()
        .filter(|u| match need {
            Need::Any => true,
            Need::UserId => !u.user_id.is_empty(),
            Need::OpenDingTalkId => !u.open_dingtalk_id.is_empty(),
        })
        .collect()
}

/// 按姓名 / 花名在通讯录里唯一解析一个人（`contact/search_contact_by_key_word`）。
pub async fn resolve_user(caller: &dyn ToolCaller, query: &str, need: Need) -> DtResult<User> {
    let query = query.trim();
    let data = caller
        .call(
            "contact",
            "search_contact_by_key_word",
            json!({ "keyword": query }),
        )
        .await?;
    select_user(&data, query, need)
}

/// 用企业人员搜索（懂花名 / 别名）唯一解析一个人（`aisearch/enterprise_person_search`）。
pub async fn resolve_enterprise_user(
    caller: &dyn ToolCaller,
    query: &str,
    need: Need,
) -> DtResult<User> {
    let query = query.trim();
    let data = caller
        .call(
            "aisearch",
            "enterprise_person_search",
            json!({ "keyword": query, "dimension": ["name"] }),
        )
        .await?;
    select_user(&data, query, need)
}

fn select_user(data: &Value, query: &str, need: Need) -> DtResult<User> {
    let data = data.clone();
    let users = extract_users(&data);
    let page = pagination(&data);
    let incomplete = match page.has_more {
        Some(h) => h,
        None => {
            !page.next_cursor.is_empty()
                || first_list(&data, &["result", "items", "users", "list"])
                    .is_some_and(|l| l.len() >= USER_SEARCH_LIMIT)
        }
    };
    if incomplete {
        return Err(DtError::resolution(format!(
            "用户 {query:?} 的候选太多、未能完整读取，请换更精确的姓名或直接用 userId / openDingTalkId"
        )));
    }
    let users = filter_need(users, need);
    match users.len() {
        0 => Err(DtError::resolution(format!(
            "没有找到与 {query:?} 唯一匹配的用户"
        ))),
        1 => Ok(users.into_iter().next().unwrap()),
        _ => Err(DtError::resolution(format!(
            "{query:?} 匹配到多个用户：{}；请用更精确的名字或稳定 ID",
            labels_users(&users)
        ))),
    }
}

/// 发送人过滤用的混合目标解析（dws `ResolveSenderTarget`）：
/// D 格式 → openDingTalkId；通讯录里 userId / openDingTalkId 精确相等 → stable_id；
/// 唯一同名 → exact；通讯录不可用或查不到 → 原值当作未验证的 userId。
/// 返回 (用户, matchType)。
pub async fn resolve_sender(
    caller: &dyn ToolCaller,
    value: &str,
) -> DtResult<(User, &'static str)> {
    let value = value.trim();
    if value.is_empty() {
        return Err(DtError::validation("发送人不能为空"));
    }
    if looks_like_open_dingtalk_id(value) {
        return Ok((
            User {
                open_dingtalk_id: value.into(),
                ..Default::default()
            },
            "stable_id",
        ));
    }
    let unverified = || {
        (
            User {
                user_id: value.into(),
                ..Default::default()
            },
            "unverified_user_id",
        )
    };
    let Ok(data) = caller
        .call(
            "contact",
            "search_contact_by_key_word",
            json!({ "keyword": value }),
        )
        .await
    else {
        return Ok(unverified());
    };
    let users = extract_users(&data);
    let stable: Vec<&User> = users
        .iter()
        .filter(|u| u.user_id == value || u.open_dingtalk_id == value)
        .collect();
    match stable.len() {
        1 => return Ok((stable[0].clone(), "stable_id")),
        n if n > 1 => {
            return Err(DtError::resolution(format!(
                "{value:?} 匹配到多个用户：{}",
                labels_users(&stable.into_iter().cloned().collect::<Vec<_>>())
            )))
        }
        _ => {}
    }
    let exact: Vec<&User> = users
        .iter()
        .filter(|u| u.name.trim().eq_ignore_ascii_case(value))
        .collect();
    match exact.len() {
        1 => Ok((exact[0].clone(), "exact")),
        0 => Ok(unverified()),
        _ => Err(DtError::resolution(format!(
            "{value:?} 匹配到多个用户：{}",
            labels_users(&exact.into_iter().cloned().collect::<Vec<_>>())
        ))),
    }
}

/// userId → openDingTalkId（通讯录里 userId 精确相等的唯一一行）。
pub async fn open_id_of_user_id(caller: &dyn ToolCaller, user_id: &str) -> DtResult<String> {
    let user_id = user_id.trim();
    let data = caller
        .call(
            "contact",
            "search_contact_by_key_word",
            json!({ "keyword": user_id }),
        )
        .await?;
    let hits: Vec<User> = extract_users(&data)
        .into_iter()
        .filter(|u| u.user_id == user_id && !u.open_dingtalk_id.is_empty())
        .collect();
    match hits.len() {
        1 => Ok(hits[0].open_dingtalk_id.clone()),
        0 => Err(DtError::resolution(format!(
            "通讯录里找不到 userId={user_id} 对应的 openDingTalkId"
        ))),
        _ => Err(DtError::resolution(format!(
            "userId={user_id} 对应多个 openDingTalkId"
        ))),
    }
}

/// 按群名唯一解析一个群（`im/search_groups`，翻页直到能证明候选完整）。
pub async fn resolve_chat(caller: &dyn ToolCaller, query: &str) -> DtResult<Chat> {
    let query = query.trim();
    if looks_like_conversation_id(query) {
        return Ok(Chat {
            open_conversation_id: query.into(),
            name: String::new(),
        });
    }
    let mut cursor = "0".to_string();
    let mut seen = vec![cursor.clone()];
    let mut chats: Vec<Chat> = Vec::new();
    let mut complete = false;
    for _ in 0..CHAT_PAGE_LIMIT {
        let data = caller
            .call(
                "im",
                "search_groups",
                json!({ "keyword": query, "limit": CHAT_PAGE_SIZE, "cursor": cursor }),
            )
            .await?;
        let rows = first_list(&data, &["result", "items", "groups", "list"])
            .map(Vec::len)
            .unwrap_or(0);
        for c in extract_chats(&data) {
            if !chats
                .iter()
                .any(|x| x.open_conversation_id == c.open_conversation_id)
            {
                chats.push(c);
            }
        }
        let page = pagination(&data);
        match page.has_more {
            Some(false) => {
                complete = true;
                break;
            }
            Some(true) => {}
            None if !page.next_cursor.is_empty() => {}
            None if (rows as u64) < CHAT_PAGE_SIZE => {
                complete = true;
                break;
            }
            None => {
                return Err(DtError::resolution(format!(
                    "群名 {query:?} 的搜索结果没有分页信息，无法证明候选完整；请直接用 openConversationId"
                )))
            }
        }
        if page.next_cursor.is_empty() || seen.contains(&page.next_cursor) {
            return Err(DtError::resolution(format!(
                "群名 {query:?} 的搜索分页中断，无法证明候选完整；请直接用 openConversationId"
            )));
        }
        seen.push(page.next_cursor.clone());
        cursor = page.next_cursor;
    }
    if !complete {
        return Err(DtError::resolution(format!(
            "群名 {query:?} 的候选超过安全页数上限；请直接用 openConversationId"
        )));
    }
    let exact: Vec<Chat> = chats
        .iter()
        .filter(|c| c.name.trim().eq_ignore_ascii_case(query))
        .cloned()
        .collect();
    let selected = if exact.is_empty() { chats } else { exact };
    match selected.len() {
        0 => Err(DtError::resolution(format!("没有找到群 {query:?}"))),
        1 => Ok(selected.into_iter().next().unwrap()),
        _ => Err(DtError::resolution(format!(
            "{query:?} 匹配到多个群：{}；请用更精确的群名或 openConversationId",
            labels_chats(&selected)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d_format() {
        // 8 字节密文 → 12 位 base64（含 1 个 '='）
        let enc = STANDARD.encode([0xfbu8, 0xff, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
        let id = format!("D{}", escape_d(&enc));
        assert!(looks_like_open_dingtalk_id(&id), "{id}");
        assert!(!looks_like_open_dingtalk_id("Dabc"));
        assert!(!looks_like_open_dingtalk_id("manager123"));
        assert!(!looks_like_open_dingtalk_id("D"));
        assert!(looks_like_conversation_id("cidABCDEFGH12+/="));
        assert!(!looks_like_conversation_id("cid123"));
        assert!(!looks_like_conversation_id("产品群"));
    }

    #[test]
    fn extract() {
        let d = json!({ "result": [
            { "userId": "u1", "openDingTalkId": "D1", "name": "张三" },
            { "meta": { "staffId": "u2", "name": "李四" } },
            { "userId": "u1", "name": "dup" },
            { "nothing": 1 }
        ]});
        let u = extract_users(&d);
        assert_eq!(u.len(), 2);
        assert_eq!(u[1].user_id, "u2");
        assert_eq!(u[1].name, "李四");
        let c = extract_chats(
            &json!({ "result": { "groups": [{ "openConversationId": "cid1", "title": "群" }] } }),
        );
        assert_eq!(c[0].name, "群");
    }
}
