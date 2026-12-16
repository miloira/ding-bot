//! 听记响应校验（移植自 dws `internal/shortcut/minutesdata`）：缺失或类型不对的集合不会被当成空结果。

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::dingtalk::{DtError, DtResult};

/// 响应不符合听记契约。
pub(super) fn bad(msg: impl Into<String>) -> DtError {
    DtError::api(msg).with_code("minutes_response_invalid")
}

fn num_str(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    match n.as_f64() {
        Some(f) if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15 => (f as i64).to_string(),
        _ => n.to_string(),
    }
}

/// dws `stringField`：第一个非空字符串（去空白）或数字。
pub(super) fn sf(m: &Map<String, Value>, keys: &[&str]) -> String {
    for k in keys {
        match m.get(*k) {
            Some(Value::String(s)) if !s.trim().is_empty() => return s.trim().to_string(),
            Some(Value::Number(n)) => return num_str(n),
            _ => {}
        }
    }
    String::new()
}

pub(super) fn sfield(v: &Value, keys: &[&str]) -> String {
    v.as_object().map(|m| sf(m, keys)).unwrap_or_default()
}

/// dws `TaskUUID`：只认听记任务 UUID 的几种拼写。
pub(super) fn task_uuid(v: &Value) -> String {
    sfield(v, &["taskUuid", "taskUUID", "task_uuid", "uuid"])
}

fn is_zero_code(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => {
            let t = s.trim();
            t.is_empty() || t == "0"
        }
        Value::Number(n) => n.as_f64() == Some(0.0),
        _ => false,
    }
}

fn envelope_message(m: &Map<String, Value>) -> String {
    for k in ["errorMsg", "message", "msg"] {
        let v = sf(m, &[k]);
        if !v.is_empty() {
            return v;
        }
    }
    "no backend error message".into()
}

/// dws `validateEnvelope`。
pub(super) fn validate_envelope(d: &Value) -> DtResult<()> {
    let m = match d.as_object() {
        Some(m) if !m.is_empty() => m,
        _ => return Err(bad("minutes response is empty")),
    };
    if m.get("success") == Some(&Value::Bool(false)) {
        return Err(bad(format!(
            "minutes backend reported failure: {}",
            envelope_message(m)
        )));
    }
    for k in ["errorCode", "dingOpenErrcode"] {
        if let Some(v) = m.get(k) {
            if !is_zero_code(v) {
                return Err(bad(format!(
                    "minutes backend reported {k}={v}: {}",
                    envelope_message(m)
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn result_obj(d: &Value) -> Option<&Map<String, Value>> {
    d.get("result").and_then(Value::as_object)
}

fn containers(d: &Value) -> Vec<&Map<String, Value>> {
    let mut out = Vec::new();
    let Some(top) = d.as_object() else { return out };
    out.push(top);
    for k in ["result", "data"] {
        if let Some(inner) = top.get(k).and_then(Value::as_object) {
            out.push(inner);
            for nk in ["result", "data"] {
                if let Some(n) = inner.get(nk).and_then(Value::as_object) {
                    out.push(n);
                }
            }
        }
    }
    out
}

fn map_items(v: &Value, field: &str) -> DtResult<Vec<Value>> {
    let Value::Array(a) = v else {
        return Err(bad(format!(
            "minutes response field {field} has type {}, want array",
            json_type(v)
        )));
    };
    for (i, x) in a.iter().enumerate() {
        if !x.is_object() {
            return Err(bad(format!(
                "minutes response field {field} item {i} has type {}, want object",
                json_type(x)
            )));
        }
    }
    Ok(a.clone())
}

fn bool_field(m: &Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| m.get(*k).and_then(Value::as_bool))
}

/// 一页已校验的听记集合。
#[derive(Debug, Clone, Default)]
pub(super) struct Page {
    pub items: Vec<Value>,
    pub has_more: bool,
    pub has_more_known: bool,
    pub next_token: String,
}

const LIST_KEYS: [&str; 6] = [
    "itemList",
    "minutesList",
    "items",
    "list",
    "records",
    "dataList",
];

fn parse_page(
    d: &Value,
    keys: &[&str],
    more_keys: &[&str],
    next_keys: &[&str],
    what: &str,
) -> DtResult<Option<Page>> {
    validate_envelope(d)?;
    let top = d.as_object().expect("validated");
    for c in containers(d) {
        for key in keys {
            let Some(v) = c.get(*key) else { continue };
            let items = map_items(v, key)?;
            let hm = bool_field(c, more_keys).or_else(|| bool_field(top, more_keys));
            let mut next = sf(c, next_keys);
            if next.is_empty() {
                next = sf(top, next_keys);
            }
            let has_more = hm.unwrap_or(false);
            if has_more && next.is_empty() {
                return Err(bad(format!(
                    "minutes {what} declares another page but omits nextToken"
                )));
            }
            return Ok(Some(Page {
                items,
                has_more,
                has_more_known: hm.is_some(),
                next_token: next,
            }));
        }
    }
    Ok(None)
}

/// dws `ParseListPage`（list_by_keyword_and_time_range）。
pub(super) fn parse_list_page(d: &Value) -> DtResult<Page> {
    parse_page(
        d,
        &LIST_KEYS,
        &["hasMore", "hasNext"],
        &["nextToken", "nextCursor", "pageToken"],
        "list",
    )?
    .ok_or_else(|| bad("minutes list response has no recognized collection (want result.itemList)"))
}

/// dws `ParseTranscriptPage`（get_minutes_transcription，result.paragraphList）。
pub(super) fn parse_transcript_page(d: &Value) -> DtResult<Page> {
    parse_page(
        d,
        &["paragraphList"],
        &["hasNext", "hasMore"],
        &["nextToken", "nextCursor"],
        "transcript",
    )?
    .ok_or_else(|| bad("minutes transcript response has no result.paragraphList collection"))
}

fn copy_first(dst: &mut Map<String, Value>, key: &str, src: &Map<String, Value>, keys: &[&str]) {
    for k in keys {
        if let Some(v) = src.get(*k).filter(|v| !v.is_null()) {
            dst.insert(key.into(), v.clone());
            return;
        }
    }
}

/// dws `ProjectList`：每行必须有真实 taskUuid。
pub(super) fn project_list(page: &Page) -> DtResult<Vec<Value>> {
    let mut out = Vec::with_capacity(page.items.len());
    for (i, item) in page.items.iter().enumerate() {
        let id = task_uuid(item);
        if id.is_empty() {
            return Err(bad(format!("minutes list item {i} has no task UUID")));
        }
        let m = item.as_object().expect("validated object");
        let mut row = Map::new();
        row.insert("taskUuid".into(), json!(id));
        copy_first(&mut row, "title", m, &["title", "name"]);
        copy_first(
            &mut row,
            "creator",
            m,
            &["creator", "creatorName", "createUserName", "creatorNick"],
        );
        if let Some(Value::String(s)) = m.get("orgName") {
            if !s.is_empty() {
                row.insert("orgName".into(), json!(s));
            }
        }
        if let Some(Value::String(s)) = m.get("flashUserInfo").and_then(|x| x.get("name")) {
            if !s.is_empty() {
                row.insert("flashUserInfo".into(), json!({ "name": s }));
            }
        }
        copy_first(
            &mut row,
            "startTime",
            m,
            &["startTime", "gmtStart", "beginTime", "createTime"],
        );
        copy_first(&mut row, "endTime", m, &["endTime", "gmtEnd", "deadline"]);
        copy_first(&mut row, "url", m, &["url", "shareUrl", "link"]);
        copy_first(&mut row, "status", m, &["status", "taskStatus", "state"]);
        out.push(Value::Object(row));
    }
    Ok(out)
}

/// dws `StableItemKey`：逐字稿段落去重键。
pub(super) fn stable_item_key(item: &Value) -> String {
    let id = sfield(item, &["paragraphId", "sentenceId", "segmentId", "id"]);
    if !id.is_empty() {
        return format!("id:{id}");
    }
    format!("json:{}", serde_json::to_string(item).unwrap_or_default())
}

/// dws `ValidateArtifact`。
pub(super) fn validate_artifact(name: &str, id: &str, d: &Value) -> DtResult<()> {
    validate_envelope(d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad(format!("minutes {name} response has no result object")));
    };
    match name {
        "basic" => {
            let actual = task_uuid(&Value::Object(r.clone()));
            if actual.is_empty() {
                return Err(bad("minutes basic response has no task UUID"));
            }
            if !id.is_empty() && actual != id {
                return Err(bad("minutes basic response task UUID mismatch"));
            }
        }
        "summary" => {
            if !r.contains_key("fullSummary") {
                return Err(bad("minutes summary response has no fullSummary field"));
            }
        }
        "keywords" => match r.get("keywords") {
            None => return Err(bad("minutes keywords response: missing keywords")),
            Some(Value::Array(_)) => {}
            Some(v) => {
                return Err(bad(format!(
                    "minutes keywords response: field keywords has type {}, want array",
                    json_type(v)
                )))
            }
        },
        "todos" => return inspect_todos(id, d).err(),
        _ => {
            if r.is_empty() {
                return Err(bad(format!("minutes {name} response result is empty")));
            }
        }
    }
    Ok(())
}

/// dws `Basic`。
pub(super) fn basic(id: &str, d: &Value) -> DtResult<Map<String, Value>> {
    validate_artifact("basic", id, d)?;
    Ok(result_obj(d).cloned().unwrap_or_default())
}

/// dws `SummaryText`（允许显式空串）。
pub(super) fn summary_text(d: &Value) -> DtResult<String> {
    validate_artifact("summary", "", d)?;
    match result_obj(d).and_then(|r| r.get("fullSummary")) {
        Some(Value::String(s)) => Ok(s.clone()),
        v => Err(bad(format!(
            "minutes summary fullSummary has type {}, want string",
            v.map(json_type).unwrap_or("null")
        ))),
    }
}

/// dws `exportSummaryText`：明确成功且 result={} 时按空摘要导出。
pub(super) fn export_summary_text(d: &Value) -> DtResult<String> {
    if let Some(r) = result_obj(d) {
        let success = d.get("success");
        if r.is_empty() && (success == Some(&Value::Bool(true)) || success == Some(&json!("true")))
        {
            validate_envelope(d)?;
            return Ok(String::new());
        }
    }
    summary_text(d)
}

/// dws `MediaURL`。
pub(super) fn media_url(d: &Value) -> DtResult<String> {
    validate_envelope(d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad("minutes media response has no result object"));
    };
    let u = sf(r, &["videoUrl", "audioUrl", "downloadUrl", "url"]);
    if u.is_empty() {
        return Err(bad("minutes media response has no audio/video URL"));
    }
    Ok(u)
}

/// dws `UploadSession`：(sessionId, presignedUrl)。
pub(super) fn upload_session(d: &Value) -> DtResult<(String, String)> {
    validate_envelope(d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad("minutes upload create response has no result object"));
    };
    let sid = sf(r, &["sessionId", "uploadId"]);
    let url = sf(r, &["presignedUrl", "uploadUrl"]);
    if sid.is_empty() || url.is_empty() {
        return Err(bad(
            "minutes upload create response is missing sessionId or presignedUrl",
        ));
    }
    Ok((sid, url))
}

/// dws `CompletedTaskUUID`。
pub(super) fn completed_task_uuid(d: &Value) -> DtResult<String> {
    validate_envelope(d)?;
    for c in containers(d) {
        let id = sf(c, &["taskUuid", "taskUUID", "task_uuid", "uuid"]);
        if !id.is_empty() {
            return Ok(id);
        }
    }
    Err(bad("minutes upload complete response has no task UUID"))
}

/// dws `RequireWriteAcknowledgement`：只接受显式 success=true 或非空 result 对象。
pub(super) fn require_ack(op: &str, d: &Value) -> DtResult<()> {
    validate_envelope(d)?;
    if let Some(s) = d.get("success") {
        if s != &Value::Bool(true) {
            return Err(bad(format!(
                "minutes {op} response has invalid success acknowledgement"
            )));
        }
        return Ok(());
    }
    if result_obj(d).is_some_and(|r| !r.is_empty()) {
        return Ok(());
    }
    Err(bad(format!(
        "minutes {op} response has no explicit successful acknowledgement"
    )))
}

/// dws `RequirePermissionMutationAcknowledgement`：resultMap 必须覆盖每个听记 × 成员。
pub(super) fn require_permission_ack(
    op: &str,
    tasks: &[String],
    members: &[String],
    d: &Value,
) -> DtResult<()> {
    validate_envelope(d)?;
    if d.get("success") != Some(&Value::Bool(true)) {
        return Err(bad(format!(
            "minutes {op} response has no explicit success=true"
        )));
    }
    let Some(r) = result_obj(d) else {
        return Err(bad(format!("minutes {op} response has no result object")));
    };
    let Some(rm) = r.get("resultMap").and_then(Value::as_object) else {
        return Err(bad(format!(
            "minutes {op} response has no result.resultMap object"
        )));
    };
    if rm.len() != tasks.len() {
        return Err(bad(format!(
            "minutes {op} resultMap covers {} task UUIDs, want {}",
            rm.len(),
            tasks.len()
        )));
    }
    let want: HashSet<String> = members.iter().map(|m| m.trim().to_string()).collect();
    for t in tasks {
        let Some(raw) = rm.get(t) else {
            return Err(bad(format!(
                "minutes {op} resultMap is missing task UUID {t}"
            )));
        };
        let Value::Array(list) = raw else {
            return Err(bad(format!(
                "minutes {op} resultMap[{t}] has type {}, want array",
                json_type(raw)
            )));
        };
        let mut got = HashSet::new();
        for (i, m) in list.iter().enumerate() {
            let v = sfield(&json!({ "member": m }), &["member"]);
            if v.is_empty() {
                return Err(bad(format!(
                    "minutes {op} resultMap[{t}][{i}] is not a member UID"
                )));
            }
            got.insert(v);
        }
        if got.len() != want.len() {
            return Err(bad(format!(
                "minutes {op} resultMap[{t}] member coverage mismatch"
            )));
        }
        if let Some(m) = want.iter().find(|m| !got.contains(*m)) {
            return Err(bad(format!(
                "minutes {op} resultMap[{t}] is missing member UID {m}"
            )));
        }
    }
    Ok(())
}

/// dws `RecordResult`：录音指令回执的 cmd 必须一致，非 create 时 taskUuid 也必须一致。
pub(super) fn record_result(cmd: &str, id: &str, d: &Value) -> DtResult<Map<String, Value>> {
    require_ack(&format!("record {cmd}"), d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad(format!(
            "minutes record {cmd} response has no result object"
        )));
    };
    let got = sf(r, &["cmd"]);
    if got != cmd {
        return Err(bad(format!(
            "minutes record response cmd {got:?} does not match {cmd:?}"
        )));
    }
    if cmd != "create" {
        let actual = task_uuid(&Value::Object(r.clone()));
        if actual.is_empty() || actual != id {
            return Err(bad(format!(
                "minutes record {cmd} response task UUID mismatch"
            )));
        }
    }
    Ok(r.clone())
}

fn int_value(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Some(i);
            }
            let f = n.as_f64()?;
            (f.is_finite() && f.fract() == 0.0 && (0.0..=2.0).contains(&f)).then_some(f as i64)
        }
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// dws `MindGraphStatus`：0=处理中，1=成功，2=失败。
pub(super) fn mind_graph_status(d: &Value) -> DtResult<(i64, Value)> {
    validate_envelope(d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad("minutes mind graph response has no result object"));
    };
    let Some(v) = r.get("taskStatus") else {
        return Err(bad("minutes mind graph response has no taskStatus"));
    };
    match int_value(v) {
        Some(s) if (0..=2).contains(&s) => Ok((s, Value::Object(r.clone()))),
        _ => Err(bad(format!(
            "minutes mind graph taskStatus is invalid: {v}"
        ))),
    }
}

/// dws `SpeakerSummaryTask`：(taskId, status 小写)。
pub(super) fn speaker_summary_task(d: &Value) -> DtResult<(String, String)> {
    require_ack("speaker summary create", d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad(
            "minutes speaker summary create response has no result object",
        ));
    };
    let task = sf(r, &["taskId", "taskID"]);
    if task.is_empty() {
        return Err(bad("minutes speaker summary create response has no taskId"));
    }
    Ok((task, sf(r, &["status"]).to_lowercase()))
}

/// dws `SpeakerSummary`。
#[derive(Debug, Clone)]
pub(super) struct Speaker {
    pub state: &'static str,
    pub status: String,
    pub task_id: String,
    pub reason: &'static str,
    pub result: Option<Value>,
}

/// dws `ParseSpeakerSummary`：只接受 completed/Finished/有正文 的形状。
pub(super) fn parse_speaker_summary(d: &Value) -> Speaker {
    let mut s = Speaker {
        state: "unsupported_shape",
        status: String::new(),
        task_id: String::new(),
        reason: "unrecognized_result",
        result: None,
    };
    if validate_envelope(d).is_err() {
        s.reason = "invalid_envelope";
        return s;
    }
    if let Some(v) = d.get("success") {
        if v != &Value::Bool(true) {
            s.reason = "invalid_envelope";
            return s;
        }
    }
    let Some(r) = result_obj(d) else { return s };
    let st = |k: &str| r.get(k).and_then(Value::as_str);
    s.task_id = st("taskId").unwrap_or_default().to_string();
    s.status = st("status").unwrap_or_default().to_string();
    let inner = st("innerStatus").unwrap_or_default();
    let content = st("content");
    let message = st("errorMsg");
    if r.get("success") == Some(&Value::Bool(false)) {
        s.state = "failed";
        s.reason = "explicit_failure";
        return s;
    }
    if s.status == "processing" {
        if inner == "Finished" || message.is_some_and(|m| !m.trim().is_empty()) {
            s.reason = "conflicting_status";
            return s;
        }
        s.state = "pending";
        s.reason = "processing";
        return s;
    }
    if s.status == "completed"
        && inner == "Finished"
        && r.get("success") == Some(&Value::Bool(true))
        && content.is_some_and(|c| !c.trim().is_empty())
        && message == Some("")
        && !s.task_id.trim().is_empty()
    {
        s.state = "ready";
        s.reason = "completed_with_content";
        s.result = Some(Value::Object(r.clone()));
    }
    s
}

/// dws `HotWords`：当前个人热词集合（[] 合法，缺失不合法），去空白、去重。
pub(super) fn hot_words(d: &Value) -> DtResult<Vec<String>> {
    validate_envelope(d)?;
    let Some(r) = result_obj(d) else {
        return Err(bad("minutes hot-word response has no result object"));
    };
    let items = match r.get("hotWordList") {
        None | Some(Value::Null) => {
            return Err(bad("minutes hot-word response has no hotWordList array"))
        }
        Some(Value::Array(a)) => a,
        Some(v) => {
            return Err(bad(format!(
                "minutes hotWordList has type {}, want array",
                json_type(v)
            )))
        }
    };
    let mut out: Vec<String> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let w = match item {
            Value::String(s) => s.trim().to_string(),
            Value::Object(m) => sf(m, &["hotWord", "word", "name", "content"]),
            _ => String::new(),
        };
        if w.is_empty() {
            return Err(bad(format!("minutes hotWordList item {i} has no word")));
        }
        if !out.contains(&w) {
            out.push(w);
        }
    }
    Ok(out)
}

pub(super) fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::String(_) => "string",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
    }
}

/// dws `TodosFact`：区分有数据 / 显式为空 / 形状未知 / 失败。
#[derive(Debug, Clone)]
pub(super) struct Todos {
    pub task_uuid: String,
    pub state: &'static str,
    pub source_field: String,
    pub items: Vec<Value>,
    pub raw: Option<Map<String, Value>>,
    pub fields: Vec<String>,
    pub types: Map<String, Value>,
    pub message: String,
}

impl Todos {
    pub fn failed(id: &str, e: &DtError) -> Todos {
        Todos {
            task_uuid: id.into(),
            state: "failed",
            source_field: String::new(),
            items: vec![],
            raw: None,
            fields: vec![],
            types: Map::new(),
            message: e.message.clone(),
        }
    }

    pub fn successful(&self) -> bool {
        self.state == "ready" || self.state == "known_empty"
    }

    pub fn err(&self) -> DtResult<()> {
        if self.successful() {
            Ok(())
        } else {
            Err(bad(self.message.clone()))
        }
    }

    pub fn ledger(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("artifact".into(), json!("todos"));
        m.insert("taskUuid".into(), json!(self.task_uuid));
        m.insert("state".into(), json!(self.state));
        m.insert("complete".into(), json!(self.successful()));
        m.insert("itemCount".into(), json!(self.items.len()));
        m.insert("observedFields".into(), json!(self.fields));
        m.insert("observedTypes".into(), Value::Object(self.types.clone()));
        m.insert("retryable".into(), json!(false));
        if !self.source_field.is_empty() {
            m.insert("sourceField".into(), json!(self.source_field));
        }
        if !self.message.is_empty() {
            m.insert("error".into(), json!(self.message));
        }
        m
    }

    pub fn payload(&self) -> Value {
        let mut p = Map::new();
        if self.successful() {
            if let Some(r) = &self.raw {
                for (k, v) in r {
                    p.insert(k.clone(), v.clone());
                }
            }
            p.insert("items".into(), Value::Array(self.items.clone()));
        }
        for (k, v) in self.ledger() {
            p.insert(k, v);
        }
        Value::Object(p)
    }
}

/// dws `InspectTodos`：只认 `actions` / `dingtalkTodoList` 两个数组字段。
pub(super) fn inspect_todos(id: &str, d: &Value) -> Todos {
    let mut f = Todos {
        task_uuid: id.into(),
        state: "failed",
        source_field: String::new(),
        items: vec![],
        raw: None,
        fields: vec![],
        types: Map::new(),
        message: String::new(),
    };
    if let Err(e) = validate_envelope(d) {
        f.message = e.message;
        return f;
    }
    let Some(r) = result_obj(d) else {
        f.state = "unsupported_shape";
        f.message = "minutes todos response has no result object".into();
        return f;
    };
    let mut fields: Vec<String> = r.keys().cloned().collect();
    fields.sort();
    f.fields = fields;
    for (k, v) in r {
        f.types.insert(k.clone(), json!(json_type(v)));
    }
    let actions = r.get("actions").and_then(Value::as_array);
    let todos = r.get("dingtalkTodoList").and_then(Value::as_array);
    let (src, items) = match (actions, todos) {
        (None, None) => {
            f.state = "unsupported_shape";
            f.message =
                "minutes todos response has neither actions nor dingtalkTodoList array".into();
            return f;
        }
        (_, Some(t)) if !t.is_empty() => ("dingtalkTodoList", t),
        (Some(a), _) if !a.is_empty() => ("actions", a),
        (_, Some(t)) => ("dingtalkTodoList", t),
        (Some(a), None) => ("actions", a),
    };
    f.source_field = src.into();
    f.items = items.clone();
    f.raw = Some(r.clone());
    f.state = if f.items.is_empty() {
        "known_empty"
    } else {
        "ready"
    };
    f
}
