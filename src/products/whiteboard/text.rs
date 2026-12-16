//! dws `internal/whiteboard/opennodes/text_validation.go` 与 `source.go` 的 `ValidateText`：
//! OpenNodes V1 富文本（`text` / `title.text`）的本地校验。不是完整的服务端 schema 校验。
use serde_json::Value;

use super::core::Obj;
use crate::dingtalk::{DtError, DtResult};
use crate::products::oa::common::verr;

/// 新建 block 的默认行高倍数（dws `opennodes.DefaultLineHeight`）。
pub const DEFAULT_LINE_HEIGHT: f64 = 1.15;

/// dws `NodeValidationError`：`OpenNodes <code>: <path><hint>；…`。
fn issue(path: &str, code: &str) -> DtError {
    issue_hint(path, code, "")
}

fn issue_hint(path: &str, code: &str, hint: &str) -> DtError {
    verr(format!(
        "OpenNodes {code}: {path}{hint}；请修正源文件后重新 render/+diff 并确认"
    ))
}

/// Go `fmt.Sprintf("%v", node["id"])`。
fn fmt_v(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "<nil>".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|f| f.is_finite())
}

fn pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// dws `textFields`：按键排序后报告第一个不允许的字段。
fn text_fields(value: &Obj, path: &str, allowed: &[&str], read_only: &[&str]) -> DtResult<()> {
    let mut keys: Vec<&String> = value.keys().collect();
    keys.sort();
    for key in keys {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        let code = if read_only.contains(&key.as_str()) {
            "readOnlyField"
        } else {
            "unknownField"
        };
        let hint = if key == "fontColor" && path.ends_with("/marks") {
            "；文字颜色请使用 marks.color"
        } else if key == "fontSize" && path.contains("/runs/") && !path.ends_with("/marks") {
            "；字号请放在 run.marks.fontSize"
        } else {
            ""
        };
        return Err(issue_hint(&format!("{path}/{}", pointer(key)), code, hint));
    }
    Ok(())
}

fn text_enum(value: &Obj, key: &str, path: &str, choices: &[&str]) -> DtResult<()> {
    if let Some(v) = value.get(key) {
        if v.as_str().is_none_or(|s| !choices.contains(&s)) {
            return Err(issue(&format!("{path}/{key}"), "invalidValue"));
        }
    }
    Ok(())
}

fn validate_text_object(value: &Value, path: &str, node_id: Option<&Value>) -> DtResult<()> {
    let Some(text) = value.as_object() else {
        return Err(issue(path, "invalidType"));
    };
    text_fields(
        text,
        path,
        &["blocks", "verticalAlign", "padding"],
        &["plainText", "writeSupport", "unsupportedFeatures"],
    )?;
    let Some(blocks) = text
        .get("blocks")
        .and_then(Value::as_array)
        .filter(|b| !b.is_empty())
    else {
        return Err(issue(&format!("{path}/blocks"), "invalidValue"));
    };
    let mut content_height = 0.0f64;
    for (bi, item) in blocks.iter().enumerate() {
        let block_path = format!("{path}/blocks/{bi}");
        let Some(block) = item.as_object() else {
            return Err(issue(&block_path, "invalidType"));
        };
        if block.contains_key("verticalAlign") {
            return Err(verr(format!(
                "节点 {} 的 {block_path}/verticalAlign 是未知字段（unknownField）；verticalAlign 仅允许位于 {path}/verticalAlign，不允许放在 paragraph/list block 内；请修正源文件后重新 render/+diff 并确认",
                fmt_v(node_id)
            )));
        }
        text_fields(
            block,
            &block_path,
            &["type", "horizontalAlign", "lineHeight", "runs"],
            &[],
        )?;
        if !block.contains_key("type") {
            return Err(issue(&format!("{block_path}/type"), "invalidValue"));
        }
        text_enum(
            block,
            "type",
            &block_path,
            &["paragraph", "bulletList", "orderedList"],
        )?;
        text_enum(
            block,
            "horizontalAlign",
            &block_path,
            &["left", "center", "right"],
        )?;
        let mut line_height = DEFAULT_LINE_HEIGHT;
        if let Some(v) = block.get("lineHeight") {
            match finite(Some(v)) {
                Some(f) if f >= 1.0 => line_height = f,
                _ => return Err(issue(&format!("{block_path}/lineHeight"), "invalidValue")),
            }
        }
        let Some(runs) = block
            .get("runs")
            .and_then(Value::as_array)
            .filter(|r| !r.is_empty())
        else {
            return Err(issue(&format!("{block_path}/runs"), "invalidValue"));
        };
        let mut font_size = 0.0f64;
        for (ri, run) in runs.iter().enumerate() {
            validate_text_run(run, &format!("{block_path}/runs/{ri}"), node_id)?;
            let size = run
                .get("marks")
                .and_then(Value::as_object)
                .and_then(|m| finite(m.get("fontSize")))
                .unwrap_or(14.0);
            font_size = font_size.max(size);
        }
        let block_height = font_size * line_height;
        if !block_height.is_finite() {
            return Err(issue(&format!("{block_path}/lineHeight"), "invalidValue"));
        }
        content_height += block_height;
    }
    if !content_height.is_finite() {
        return Err(issue(&format!("{path}/blocks"), "invalidValue"));
    }
    text_enum(text, "verticalAlign", path, &["top", "center", "bottom"])?;
    if let Some(padding) = text.get("padding") {
        let values: Vec<&Value> = match padding {
            Value::Array(pair) => {
                if pair.len() != 2 {
                    return Err(issue(&format!("{path}/padding"), "invalidValue"));
                }
                pair.iter().collect()
            }
            other => vec![other],
        };
        for (i, v) in values.into_iter().enumerate() {
            let Some(n) = finite(Some(v)).filter(|n| *n >= 0.0) else {
                return Err(issue(&format!("{path}/padding"), "invalidValue"));
            };
            if i == 0 && (content_height + n * 2.0).is_infinite() {
                return Err(issue(&format!("{path}/padding"), "invalidValue"));
            }
        }
    }
    Ok(())
}

fn validate_text_run(value: &Value, path: &str, node_id: Option<&Value>) -> DtResult<()> {
    let Some(run) = value.as_object() else {
        return Err(issue(path, "invalidType"));
    };
    text_fields(run, path, &["text", "marks", "link"], &[])?;
    let Some(content) = run.get("text").and_then(Value::as_str) else {
        return Err(issue(&format!("{path}/text"), "invalidType"));
    };
    if content.contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
        return Err(verr(format!(
            "节点 {} 的 {path}/text 含非法换行符；请拆成独立 paragraph blocks（空行使用空文本段落），保留样式后重新 render 并确认预览",
            fmt_v(node_id)
        )));
    }
    if let Some(v) = run.get("link") {
        let Some(link) = v.as_object() else {
            return Err(issue(&format!("{path}/link"), "invalidType"));
        };
        text_fields(link, &format!("{path}/link"), &["url"], &[])?;
        let Some(url) = link.get("url") else {
            return Err(issue(&format!("{path}/link/url"), "required"));
        };
        if !writable_text_link(url) {
            return Err(issue(&format!("{path}/link/url"), "invalidValue"));
        }
    }
    let Some(v) = run.get("marks") else {
        return Ok(());
    };
    let Some(marks) = v.as_object() else {
        return Err(issue(&format!("{path}/marks"), "invalidType"));
    };
    let mp = format!("{path}/marks");
    text_fields(
        marks,
        &mp,
        &[
            "fontFamily",
            "fontSize",
            "bold",
            "italic",
            "underline",
            "strike",
            "color",
            "highlight",
        ],
        &[],
    )?;
    if let Some(v) = marks.get("fontFamily") {
        if v.as_str().is_none_or(|s| s.trim().is_empty()) {
            return Err(issue(&format!("{mp}/fontFamily"), "invalidValue"));
        }
    }
    if let Some(v) = marks.get("fontSize") {
        if finite(Some(v)).is_none_or(|n| n <= 0.0) {
            return Err(issue(&format!("{mp}/fontSize"), "invalidValue"));
        }
    }
    for key in ["bold", "italic", "underline", "strike"] {
        if marks.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(issue(&format!("{mp}/{key}"), "invalidType"));
        }
    }
    for key in ["color", "highlight"] {
        if let Some(v) = marks.get(key) {
            if v.as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err(issue(&format!("{mp}/{key}"), "invalidValue"));
            }
        }
    }
    Ok(())
}

/// dws `writableTextLink`：相对链接或 http/https/mailto/tel/dingtalk；UTF-16 长度 ≤ 2048。
fn writable_text_link(value: &Value) -> bool {
    let Some(url) = value.as_str() else {
        return false;
    };
    if url.is_empty() || url.encode_utf16().count() > 2048 {
        return false;
    }
    if url
        .chars()
        .any(|r| r <= '\u{1f}' || r == '\u{7f}' || r == '<' || r == '>')
    {
        return false;
    }
    // (?i)^([a-z][a-z0-9+.-]*):
    let t = url.trim();
    let mut chars = t.char_indices();
    let Some((_, first)) = chars.next() else {
        return true;
    };
    if !first.is_ascii_alphabetic() {
        return true;
    }
    for (i, c) in chars {
        if c == ':' {
            let proto = t[..i].to_ascii_lowercase();
            return ["http", "https", "mailto", "tel", "dingtalk"].contains(&proto.as_str());
        }
        if !(c.is_ascii_alphanumeric() || c == '+' || c == '.' || c == '-') {
            return true;
        }
    }
    true
}

/// dws `opennodes.ValidateText`：校验每个节点的 `text` 与 `title.text`。
pub fn validate_text(nodes: &[Obj]) -> DtResult<()> {
    for (i, n) in nodes.iter().enumerate() {
        if let Some(t) = n.get("text") {
            validate_text_object(t, &format!("/source/nodes/{i}/text"), n.get("id"))?;
        }
        if let Some(title) = n.get("title").and_then(Value::as_object) {
            if let Some(t) = title.get("text") {
                validate_text_object(t, &format!("/source/nodes/{i}/title/text"), n.get("id"))?;
            }
        }
    }
    Ok(())
}
