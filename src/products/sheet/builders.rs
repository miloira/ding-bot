//! dws `internal/helpers/sheet_batch.go` / `sheet_style.go` / `sheet_validate.go` 的参数构造与校验：
//! 单命令和 `batch-update` 共用同一套 builder（输入是 CLI 风格的 kebab-case 键，输出是 MCP 参数）。
use serde_json::{json, Map, Value};

use crate::dingtalk::{DtError, DtResult};

pub(crate) type Obj = Map<String, Value>;

pub(crate) fn e(msg: impl Into<String>) -> DtError {
    DtError::validation(msg)
}

/// Go `%T` 的近似写法。
pub(crate) fn go_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "<nil>",
        Value::Bool(_) => "bool",
        Value::Number(_) => "float64",
        Value::String(_) => "string",
        Value::Array(_) => "[]interface {}",
        Value::Object(_) => "map[string]interface {}",
    }
}

/// Go `fmt.Sprintf("%v", v)` 的近似写法（标量精确，复合值用 JSON）。
pub(crate) fn go_fmt(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".into(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 1e21 {
                    format!("{}", f as i64)
                } else {
                    f.to_string()
                }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

/* ---------------- 字段读取（dws batchStr / batchInt / ...） ---------------- */

/// dws `batchStr`：第一个存在的键按 `%v` 转字符串；都不存在为空串。
pub(crate) fn bstr(input: &Obj, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = input.get(*k) {
            return go_fmt(v);
        }
    }
    String::new()
}

/// dws `batchStrOr`。
fn bstr_or(input: &Obj, key: &str, default: &str) -> String {
    match input.get(key) {
        Some(v) if !v.is_null() => {
            let s = go_fmt(v);
            if s.is_empty() {
                default.into()
            } else {
                s
            }
        }
        _ => default.into(),
    }
}

/// dws `batchInt`：数字截断；其他值按 `%v` 再 `Sscanf("%d")`，失败为 0。
fn bint(input: &Obj, keys: &[&str]) -> i64 {
    for k in keys {
        if let Some(v) = input.get(*k) {
            if let Value::Number(n) = v {
                return n
                    .as_i64()
                    .unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64);
            }
            let s = go_fmt(v);
            let t = s.trim_start();
            let (sign, rest) = match t.strip_prefix('-') {
                Some(r) => (-1, r),
                None => (1, t.strip_prefix('+').unwrap_or(t)),
            };
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            return digits.parse::<i64>().map(|n| n * sign).unwrap_or(0);
        }
    }
    0
}

fn has_any(input: &Obj, keys: &[&str]) -> bool {
    keys.iter().any(|k| input.contains_key(*k))
}

fn loose_key(s: &str) -> String {
    s.replace(['_', '-'], "").to_lowercase()
}

/// dws `rejectUnknownFields`：未知字段报错；仅大小写 / 连字符 / 下划线不同的给出拼写提示。
pub(crate) fn reject_unknown(item: &Obj, what: &str, allowed: &[&str]) -> DtResult<()> {
    let mut canonical: Vec<&str> = Vec::new();
    let mut by_loose: Vec<(String, &str)> = Vec::new();
    for f in allowed {
        let l = loose_key(f);
        if !by_loose.iter().any(|(k, _)| *k == l) {
            by_loose.push((l, f));
            canonical.push(f);
        }
    }
    let mut keys: Vec<&String> = item.keys().collect();
    keys.sort();
    for k in keys {
        if allowed.contains(&k.as_str()) {
            continue;
        }
        if let Some((_, want)) = by_loose.iter().find(|(l, _)| *l == loose_key(k)) {
            return Err(e(format!("字段 {k:?} 拼写不符合契约，应为 {want:?}")));
        }
        return Err(e(format!(
            "未知字段 {k:?}（{what}只接受 {}）",
            canonical.join(" / ")
        )));
    }
    Ok(())
}

fn fields(input: &Obj, allowed: &[&str]) -> DtResult<()> {
    reject_unknown(input, "batch input", allowed)
}

/// dws `requiredBatchString`。
pub(crate) fn req_str(input: &Obj, key: &str) -> DtResult<String> {
    match input.get(key) {
        None => Err(e(format!("{key} 必填"))),
        Some(Value::String(s)) if s.trim().is_empty() => Err(e(format!("{key} 不能为空"))),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Err(e(format!("{key} 必须是字符串，实际是 {}", go_type(v)))),
    }
}

/// dws `optionalBatchString`。
fn opt_str(input: &Obj, key: &str) -> DtResult<Option<String>> {
    match input.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(v) => Err(e(format!("{key} 必须是字符串，实际是 {}", go_type(v)))),
    }
}

/// dws `optionalBatchBool`。
fn opt_bool(input: &Obj, key: &str) -> DtResult<Option<bool>> {
    match input.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(v) => Err(e(format!(
            "{key} 必须是布尔值 true 或 false，实际是 {}",
            go_type(v)
        ))),
    }
}

/// dws `batchStrictInt`。
pub(crate) fn strict_int(
    input: &Obj,
    key: &str,
    min: i64,
    max: i64,
    required: bool,
) -> DtResult<Option<i64>> {
    let Some(v) = input.get(key) else {
        return if required {
            Err(e(format!("{key} 必填")))
        } else {
            Ok(None)
        };
    };
    let n = match v {
        Value::Number(n) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if !f.is_finite() || f.fract() != 0.0 {
                    return Err(e(format!("{key} 必须是整数，当前值: {}", go_fmt(v))));
                }
                f as i64
            }
        },
        other => return Err(e(format!("{key} 必须是整数，实际是 {}", go_type(other)))),
    };
    if n < min || n > max {
        return Err(e(format!("{key} 必须在 {min}~{max} 范围内，当前值: {n}")));
    }
    Ok(Some(n))
}

const MAX_I32: i64 = i32::MAX as i64;

fn json_of(input: &Obj, key: &str) -> Option<DtResult<Value>> {
    let v = input.get(key)?;
    Some(match v {
        Value::String(s) => serde_json::from_str::<Value>(s).map_err(|err| e(err.to_string())),
        other => Ok(other.clone()),
    })
}

/// dws `batchJSONArray`：值可以是数组，或 JSON 数组字符串。
pub(crate) fn json_array(input: &Obj, key: &str, required: bool) -> DtResult<Option<Vec<Value>>> {
    let Some(r) = json_of(input, key) else {
        return if required {
            Err(e(format!("{key} 必填")))
        } else {
            Ok(None)
        };
    };
    let arr = match r {
        Ok(Value::Array(a)) => a,
        Ok(Value::Null) => vec![],
        Ok(other) => {
            return Err(e(format!(
                "{key} 必须是 JSON 数组: json: cannot unmarshal {} into Go value of type []interface {{}}",
                json_kind(&other)
            )))
        }
        Err(err) => return Err(e(format!("{key} 必须是 JSON 数组: {}", err.message))),
    };
    if required && arr.is_empty() {
        return Err(e(format!("{key} 不能为空数组")));
    }
    Ok(Some(arr))
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::Null => "null",
    }
}

/// dws `batchJSONObject`：值可以是对象，或 JSON 对象字符串。
pub(crate) fn json_object(input: &Obj, key: &str, required: bool) -> DtResult<Option<Obj>> {
    let Some(r) = json_of(input, key) else {
        return if required {
            Err(e(format!("{key} 必填")))
        } else {
            Ok(None)
        };
    };
    let obj = match r {
        Ok(Value::Object(m)) => m,
        Ok(Value::Null) => return Err(e(format!("{key} 不能为空 object"))),
        Ok(other) => {
            return Err(e(format!(
                "{key} 必须是 JSON object: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                json_kind(&other)
            )))
        }
        Err(err) => return Err(e(format!("{key} 必须是 JSON object: {}", err.message))),
    };
    if required && obj.is_empty() {
        return Err(e(format!("{key} 不能为空 object")));
    }
    Ok(Some(obj))
}

/// dws `batchJSONText`：字符串原样；其他值编码成 JSON 文本。
fn json_text(input: &Obj, key: &str) -> Option<String> {
    input.get(key).map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

fn obj(pairs: Vec<(&str, Value)>) -> Obj {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/* ---------------- 简单 builder（dws legacyBatchBuilder） ---------------- */

pub(crate) fn clear_range(i: &Obj) -> DtResult<Obj> {
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("range", json!(bstr(i, &["range"]))),
        ("type", json!(bstr_or(i, "type", "content"))),
    ]))
}

pub(crate) fn set_cell_range(i: &Obj) -> DtResult<Obj> {
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("rangeAddress", json!(bstr(i, &["range"]))),
        ("cells", i.get("values").cloned().unwrap_or(Value::Null)),
    ]))
}

pub(crate) fn merge_cells(i: &Obj) -> DtResult<Obj> {
    let mt = bstr(i, &["merge-type"]);
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("range", json!(bstr(i, &["range"]))),
        (
            "mergeType",
            json!(if mt.is_empty() { "mergeAll".into() } else { mt }),
        ),
    ]))
}

pub(crate) fn unmerge_cells(i: &Obj) -> DtResult<Obj> {
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("range", json!(bstr(i, &["range"]))),
    ]))
}

pub(crate) fn fill_range(i: &Obj) -> DtResult<Obj> {
    let mut a = obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("sourceRange", json!(bstr(i, &["source-range"]))),
        ("destinationRange", json!(bstr(i, &["target-range"]))),
    ]);
    let ft = bstr(i, &["fill-type"]);
    if !ft.is_empty() {
        a.insert("fillType".into(), json!(ft));
    }
    Ok(a)
}

pub(crate) fn copy_range(i: &Obj) -> DtResult<Obj> {
    let mut a = obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("sourceRange", json!(bstr(i, &["source-range"]))),
        ("destinationRange", json!(bstr(i, &["target-range"]))),
    ]);
    for (k, m) in [
        ("target-sheet-id", "targetSheetId"),
        ("paste-type", "pasteType"),
    ] {
        let v = bstr(i, &[k]);
        if !v.is_empty() {
            a.insert(m.into(), json!(v));
        }
    }
    Ok(a)
}

pub(crate) fn add_dimension(i: &Obj) -> DtResult<Obj> {
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("dimension", json!(bstr(i, &["dimension"]))),
        ("length", json!(bint(i, &["length"]))),
    ]))
}

pub(crate) fn set_dropdown(i: &Obj) -> DtResult<Obj> {
    let mut a = obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("range", json!(bstr(i, &["range"]))),
    ]);
    if let Some(o) = i.get("options").filter(|v| !v.is_null()) {
        a.insert("options".into(), o.clone());
    }
    let sr = bstr(i, &["source-range"]);
    if !sr.is_empty() {
        a.insert(
            "sourceRange".into(),
            json!({ "sheetId": bstr(i, &["source-sheet-id"]), "a1Notation": sr }),
        );
    }
    if let Some(v) = i.get("multi-select") {
        a.insert("enableMultiSelect".into(), v.clone());
    }
    Ok(a)
}

pub(crate) fn delete_dropdown(i: &Obj) -> DtResult<Obj> {
    unmerge_cells(i)
}

pub(crate) fn csv_put(i: &Obj) -> DtResult<Obj> {
    let mut a = obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("csv", json!(normalize_csv(&bstr(i, &["csv"])))),
        ("startCell", json!(bstr(i, &["start-cell"]))),
    ]);
    if let Some(v) = i.get("allow-overwrite") {
        a.insert("allowOverwrite".into(), v.clone());
    }
    if let Some(v) = i.get("auto-convert") {
        a.insert("autoConvert".into(), v.clone());
    }
    Ok(a)
}

/// CSV 正文规范化：去掉 `\r` 与 UTF-8 BOM（dws `resolveCsvContent` 的文本部分；
/// `@文件` / `-` 读取由调用方先完成）。
pub(crate) fn normalize_csv(s: &str) -> String {
    let s = s.replace('\r', "");
    s.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(s)
}

pub(crate) fn delete_float_image(i: &Obj) -> DtResult<Obj> {
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("floatImageId", json!(bstr(i, &["float-image-id"]))),
    ]))
}

pub(crate) fn update_dimension(i: &Obj) -> DtResult<Obj> {
    let mut a = obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("dimension", json!(bstr(i, &["dimension"]).to_uppercase())),
        ("startIndex", json!(bstr(i, &["start-index"]))),
        ("length", json!(bint(i, &["length"]))),
    ]);
    let px = bint(i, &["pixel-size", "pixelSize"]);
    if px != 0 {
        a.insert("pixelSize".into(), json!(px));
    }
    if let Some(v) = i.get("hidden") {
        a.insert("hidden".into(), v.clone());
    }
    Ok(a)
}

pub(crate) fn group_dimension(i: &Obj) -> DtResult<Obj> {
    let mut gs = bstr(i, &["group-state", "groupState"]);
    if gs.is_empty() {
        gs = "expand".into();
    }
    Ok(obj(vec![
        ("sheetId", json!(bstr(i, &["sheet-id"]))),
        ("range", json!(bstr(i, &["range"]))),
        ("groupState", json!(gs)),
    ]))
}

pub(crate) fn ungroup_dimension(i: &Obj) -> DtResult<Obj> {
    unmerge_cells(i)
}

/* ---------------- 严格 builder ---------------- */

fn dimension_of(i: &Obj) -> DtResult<String> {
    let d = req_str(i, "dimension")?.trim().to_uppercase();
    if d != "ROWS" && d != "COLUMNS" {
        return Err(e(format!("dimension 必须为 ROWS 或 COLUMNS，当前值: {d}")));
    }
    Ok(d)
}

fn all_letters(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphabetic())
}

/// dws `batchDimensionA1Index`：返回 (工作表前缀, 0-based 下标)。
fn dimension_a1_index(
    v: &Value,
    dimension: &str,
    field: &str,
    allow_prefix: bool,
) -> DtResult<(String, i64)> {
    let Value::String(text) = v else {
        if dimension != "ROWS" {
            return Err(e(format!(
                "{field} 在 dimension=COLUMNS 时必须是列字母字符串，实际是 {}",
                go_type(v)
            )));
        }
        let mut m = Obj::new();
        m.insert(field.into(), v.clone());
        let n = strict_int(&m, field, 1, MAX_I32, true)?.unwrap_or(1);
        return Ok((String::new(), n - 1));
    };
    let original = text.trim().to_string();
    let mut t = original.clone();
    if t.is_empty() {
        return Err(e(format!("{field} 不能为空")));
    }
    let mut prefix = String::new();
    if let Some(bang) = t.find('!') {
        if !allow_prefix {
            return Err(e(format!(
                "{field} 不支持工作表前缀，请通过 sheet-id 指定工作表"
            )));
        }
        if t[bang + 1..].contains('!') {
            return Err(e(format!("{field} 工作表前缀格式非法: {t}")));
        }
        prefix = t[..bang].trim().to_string();
        t = t[bang + 1..].trim().to_string();
        if prefix.is_empty() || t.is_empty() {
            return Err(e(format!("{field} 工作表前缀格式非法: {original}")));
        }
    }
    if dimension == "ROWS" {
        return match t.parse::<i32>() {
            Ok(n) if n >= 1 => Ok((prefix, n as i64 - 1)),
            _ => Err(e(format!(
                "{field} 在 dimension=ROWS 时必须是 1-based 行号，当前值: {t}"
            ))),
        };
    }
    if !all_letters(&t) {
        return Err(e(format!(
            "{field} 在 dimension=COLUMNS 时必须是列字母，如 A 或 AB，当前值: {t}"
        )));
    }
    let mut col: i64 = 0;
    for c in t.to_uppercase().bytes() {
        let d = (c - b'A') as i64 + 1;
        if col > (MAX_I32 - d) / 26 {
            return Err(e(format!("{field} 列字母超出支持范围: {t}")));
        }
        col = col * 26 + d;
    }
    Ok((prefix, col - 1))
}

pub(crate) fn delete_dimension(i: &Obj) -> DtResult<Obj> {
    fields(
        i,
        &[
            "sheet-id",
            "dimension",
            "position",
            "length",
            "startIndex",
            "count",
        ],
    )?;
    let mut sheet = req_str(i, "sheet-id")?;
    let dim = dimension_of(i)?;
    let public = has_any(i, &["position", "length"]);
    let raw = has_any(i, &["startIndex", "count"]);
    if public && raw {
        return Err(e("position/length 与 startIndex/count 不能混用"));
    }
    let (start, count) = if public {
        let pos = i.get("position").ok_or_else(|| e("position 必填"))?;
        let (p, idx) = dimension_a1_index(pos, &dim, "position", true)?;
        if !p.is_empty() {
            sheet = p;
        }
        (idx, strict_int(i, "length", 1, 5000, true)?.unwrap_or(0))
    } else if raw {
        let s = strict_int(i, "startIndex", 0, MAX_I32, true)?.unwrap_or(0);
        (s, strict_int(i, "count", 1, 5000, true)?.unwrap_or(0))
    } else {
        return Err(e("position/length 必填"));
    };
    Ok(obj(vec![
        ("sheetId", json!(sheet)),
        ("dimension", json!(dim)),
        ("startIndex", json!(start)),
        ("count", json!(count)),
    ]))
}

pub(crate) fn move_dimension(i: &Obj) -> DtResult<Obj> {
    fields(
        i,
        &[
            "sheet-id",
            "dimension",
            "start-index",
            "end-index",
            "destination-index",
            "startIndex",
            "endIndex",
            "destinationIndex",
        ],
    )?;
    let sheet = req_str(i, "sheet-id")?;
    let dim = dimension_of(i)?;
    let public = has_any(i, &["start-index", "end-index", "destination-index"]);
    let raw = has_any(i, &["startIndex", "endIndex", "destinationIndex"]);
    if public && raw {
        return Err(e(
            "start-index/end-index/destination-index 与 startIndex/endIndex/destinationIndex 不能混用",
        ));
    }
    let (s, en, d) = if public {
        for k in ["start-index", "end-index", "destination-index"] {
            if !i.contains_key(k) {
                return Err(e(format!("{k} 必填")));
            }
        }
        let (_, s) = dimension_a1_index(&i["start-index"], &dim, "start-index", false)?;
        let (_, en) = dimension_a1_index(&i["end-index"], &dim, "end-index", false)?;
        let (_, d) = dimension_a1_index(&i["destination-index"], &dim, "destination-index", false)?;
        (s, en, d)
    } else if raw {
        (
            strict_int(i, "startIndex", 0, MAX_I32, true)?.unwrap_or(0),
            strict_int(i, "endIndex", 0, MAX_I32, true)?.unwrap_or(0),
            strict_int(i, "destinationIndex", 0, MAX_I32, true)?.unwrap_or(0),
        )
    } else {
        return Err(e("start-index/end-index/destination-index 必填"));
    };
    if en < s {
        return Err(e("end-index 必须大于等于 start-index"));
    }
    if en - s + 1 > 5000 {
        return Err(e("移动范围最多包含 5000 行或列"));
    }
    if d >= s && d <= en {
        return Err(e("destination-index 不能落在源范围内"));
    }
    Ok(obj(vec![
        ("sheetId", json!(sheet)),
        ("dimension", json!(dim)),
        ("startIndex", json!(s)),
        ("endIndex", json!(en)),
        ("destinationIndex", json!(d)),
    ]))
}

pub(crate) fn set_style(i: &Obj) -> DtResult<Obj> {
    let mut allowed = vec!["sheet-id", "range"];
    allowed.extend_from_slice(STYLE_FLAGS);
    fields(i, &allowed)?;
    let sheet = req_str(i, "sheet-id")?;
    let range = req_str(i, "range")?;
    let (rows, cols) = parse_a1_range(&range)?;
    let mut spec = StyleSpec::default();
    for (k, t) in [
        ("bg-color", &mut spec.bg_color),
        ("h-align", &mut spec.h_align),
        ("v-align", &mut spec.v_align),
        ("font-color", &mut spec.font_color),
        ("font-weight", &mut spec.font_weight),
        ("word-wrap", &mut spec.word_wrap),
        ("number-format", &mut spec.number_format),
        ("font-style", &mut spec.font_style),
        ("font-line", &mut spec.font_line),
        ("font-family", &mut spec.font_family),
    ] {
        if let Some(v) = opt_str(i, k)? {
            *t = v;
        }
    }
    if let Some(v) = strict_int(i, "font-size", 1, MAX_I32, false)? {
        spec.font_size = v;
    }
    for (k, t) in [
        ("bg-colors-json", &mut spec.bg_colors_json),
        ("font-sizes-json", &mut spec.font_sizes_json),
        ("h-aligns-json", &mut spec.h_aligns_json),
        ("v-aligns-json", &mut spec.v_aligns_json),
        ("font-colors-json", &mut spec.font_colors_json),
        ("font-weights-json", &mut spec.font_weights_json),
        ("border-styles-json", &mut spec.border_styles_json),
    ] {
        if let Some(v) = json_text(i, k) {
            *t = v;
        }
    }
    let cells = build_style_cells(&spec, rows, cols)?;
    Ok(obj(vec![
        ("sheetId", json!(sheet)),
        ("rangeAddress", json!(range)),
        ("cells", cells),
    ]))
}

pub(crate) fn replace(i: &Obj) -> DtResult<Obj> {
    fields(
        i,
        &[
            "sheet-id",
            "find",
            "replacement",
            "range",
            "match-case",
            "match-entire-cell",
            "use-regexp",
            "match-formula",
            "include-hidden",
        ],
    )?;
    let sheet = req_str(i, "sheet-id")?;
    let find = req_str(i, "find")?;
    let repl = opt_str(i, "replacement")?.ok_or_else(|| e("replacement 必填（允许空字符串）"))?;
    let mut a = obj(vec![
        ("sheetId", json!(sheet)),
        ("text", json!(find)),
        ("replaceText", json!(repl)),
    ]);
    if let Some(r) = opt_str(i, "range")?.filter(|s| !s.is_empty()) {
        a.insert("range".into(), json!(r));
    }
    for (k, m) in [
        ("match-case", "matchCase"),
        ("match-entire-cell", "matchEntireCell"),
        ("use-regexp", "useRegExp"),
        ("match-formula", "matchFormulaText"),
        ("include-hidden", "includeHidden"),
    ] {
        a.insert(m.into(), json!(opt_bool(i, k)?.unwrap_or(false)));
    }
    Ok(a)
}

pub(crate) fn insert_dimension(i: &Obj) -> DtResult<Obj> {
    fields(i, &["sheet-id", "dimension", "position", "length"])?;
    let sheet = req_str(i, "sheet-id")?;
    let dim = req_str(i, "dimension")?.to_uppercase();
    if dim != "ROWS" && dim != "COLUMNS" {
        return Err(e(format!(
            "dimension 必须为 ROWS 或 COLUMNS，当前值: {dim}"
        )));
    }
    let pos = req_str(i, "position")?;
    let len = strict_int(i, "length", 1, 5000, true)?.unwrap_or(0);
    Ok(obj(vec![
        ("sheetId", json!(sheet)),
        ("dimension", json!(dim)),
        ("position", json!(pos)),
        ("length", json!(len)),
    ]))
}

pub(crate) fn move_range(i: &Obj) -> DtResult<Obj> {
    fields(
        i,
        &[
            "sheet-id",
            "source-range",
            "target-range",
            "target-sheet-id",
        ],
    )?;
    let mut a = obj(vec![
        ("sheetId", json!(req_str(i, "sheet-id")?)),
        ("sourceRange", json!(req_str(i, "source-range")?)),
        ("destinationRange", json!(req_str(i, "target-range")?)),
    ]);
    if let Some(t) = opt_str(i, "target-sheet-id")?.filter(|s| !s.is_empty()) {
        a.insert("targetSheetId".into(), json!(t));
    }
    Ok(a)
}

pub(crate) fn sort_range(i: &Obj) -> DtResult<Obj> {
    fields(i, &["sheet-id", "range", "sort-keys", "has-header"])?;
    let sheet = req_str(i, "sheet-id")?;
    let range = req_str(i, "range")?;
    let keys = json_array(i, "sort-keys", true)?.unwrap_or_default();
    for (n, k) in keys.iter().enumerate() {
        if !k.is_object() {
            return Err(e(format!("sort-keys[{n}] 必须是 object")));
        }
    }
    let mut a = obj(vec![
        ("sheetId", json!(sheet)),
        ("range", json!(range)),
        ("sortKeys", Value::Array(keys)),
    ]);
    if let Some(h) = opt_bool(i, "has-header")? {
        a.insert("hasHeader".into(), json!(h));
    }
    Ok(a)
}

pub(crate) fn create_sheet(i: &Obj) -> DtResult<Obj> {
    fields(i, &["name"])?;
    Ok(obj(vec![("name", json!(req_str(i, "name")?))]))
}

pub(crate) fn sheet_id_only(i: &Obj) -> DtResult<Obj> {
    fields(i, &["sheet-id"])?;
    Ok(obj(vec![("sheetId", json!(req_str(i, "sheet-id")?))]))
}

/// dws `buildUpdateSheetArgs`；`reject_mixed`=true 用于 batch-update（index 只能单独更新）。
pub(crate) fn update_sheet(i: &Obj, reject_mixed: bool) -> DtResult<Obj> {
    fields(
        i,
        &[
            "sheet-id",
            "name",
            "title",
            "index",
            "hidden",
            "frozen-row-count",
            "frozen-column-count",
            "tab-color",
        ],
    )?;
    let mut a = obj(vec![("sheetId", json!(req_str(i, "sheet-id")?))]);
    let name = opt_str(i, "name")?;
    let title = opt_str(i, "title")?;
    if name.is_some() && title.is_some() {
        return Err(e("name 与 title 是别名，不能同时指定"));
    }
    let name_set = name.is_some() || title.is_some();
    if let Some(t) = name.or(title) {
        a.insert("title".into(), json!(t));
    }
    let index = strict_int(i, "index", 0, MAX_I32, false)?;
    if let Some(n) = index {
        a.insert("index".into(), json!(n));
    }
    let hidden = opt_bool(i, "hidden")?;
    if let Some(h) = hidden {
        a.insert("hidden".into(), json!(h));
    }
    for (k, m) in [
        ("frozen-row-count", "frozenRowCount"),
        ("frozen-column-count", "frozenColumnCount"),
    ] {
        if let Some(n) = strict_int(i, k, 0, MAX_I32, false)? {
            a.insert(m.into(), json!(n));
        }
    }
    if let Some(c) = opt_str(i, "tab-color")? {
        a.insert("tabColor".into(), json!(c));
    }
    let nn = |k: &str| i.get(k).is_some_and(|v| !v.is_null());
    let has_prop = name_set
        || hidden.is_some()
        || nn("frozen-row-count")
        || nn("frozen-column-count")
        || nn("tab-color");
    if reject_mixed && index.is_some() && has_prop {
        return Err(e("batch-update 的 update 子操作中，index 只能单独更新，不能与 name/title/hidden/frozen-row-count/frozen-column-count/tab-color 混用；请拆为两个 update：先更新其他属性，再单独更新 index，使用相同、稳定的 sheet-id"));
    }
    if index.is_none() && !has_prop {
        return Err(e(
            "name/title/index/hidden/frozen-row-count/frozen-column-count/tab-color 至少指定一个",
        ));
    }
    Ok(a)
}

pub(crate) fn gridline(i: &Obj, visibility: &str) -> DtResult<Obj> {
    let mut a = sheet_id_only(i)?;
    a.insert("visibility".into(), json!(visibility));
    Ok(a)
}

/// dws `buildBatchObjectDeleteArgs`。
pub(crate) fn object_delete(i: &Obj, cli_id: &str, mcp_id: &str) -> DtResult<Obj> {
    fields(i, &["sheet-id", cli_id])?;
    let sheet = req_str(i, "sheet-id")?;
    let id = req_str(i, cli_id)?;
    Ok(obj(vec![("sheetId", json!(sheet)), (mcp_id, json!(id))]))
}

const COND_KEYS: &[&str] = &[
    "numberCondition",
    "textCondition",
    "emptyCondition",
    "errorCondition",
    "duplicateCondition",
    "formulaCondition",
    "rankCondition",
    "averageCondition",
    "stdevCondition",
    "dataBarCondition",
    "iconSetCondition",
    "colorScaleCondition",
];

/// dws `buildBatchCondFormatArgs`。
pub(crate) fn cond_format(i: &Obj, update: bool) -> DtResult<Obj> {
    let mut allowed = vec![
        "sheet-id",
        "ranges",
        "condition",
        "cell-style",
        "data-bar-style",
    ];
    if update {
        allowed.push("rule-id");
    }
    fields(i, &allowed)?;
    let mut a = obj(vec![("sheetId", json!(req_str(i, "sheet-id")?))]);
    if update {
        a.insert("ruleId".into(), json!(req_str(i, "rule-id")?));
    }
    let ranges = json_array(i, "ranges", !update)?;
    if let Some(r) = &ranges {
        for (n, it) in r.iter().enumerate() {
            if !it.as_str().is_some_and(|s| !s.trim().is_empty()) {
                return Err(e(format!("ranges[{n}] 必须是非空字符串")));
            }
        }
        a.insert("ranges".into(), Value::Array(r.clone()));
    }
    let cond = json_object(i, "condition", !update)?;
    if let Some(c) = &cond {
        if c.len() != 1 {
            return Err(e("condition 必须且只能包含一种条件类型"));
        }
        for (k, v) in c {
            if !COND_KEYS.contains(&k.as_str()) {
                return Err(e(format!("condition 包含不支持的条件类型 {k:?}")));
            }
            if !v.is_object() {
                return Err(e(format!("condition.{k} 必须是 object")));
            }
            a.insert(k.clone(), v.clone());
        }
    }
    for (k, m) in [
        ("cell-style", "cellStyle"),
        ("data-bar-style", "dataBarStyle"),
    ] {
        if let Some(v) = json_object(i, k, false)? {
            a.insert(m.into(), Value::Object(v));
        }
    }
    let nn = |k: &str| i.get(k).is_some_and(|v| !v.is_null());
    if update && ranges.is_none() && cond.is_none() && !nn("cell-style") && !nn("data-bar-style") {
        return Err(e("ranges/condition/cell-style/data-bar-style 至少指定一个"));
    }
    Ok(a)
}

pub(crate) fn create_filter(i: &Obj) -> DtResult<Obj> {
    fields(i, &["sheet-id", "range", "criteria"])?;
    let mut a = obj(vec![
        ("sheetId", json!(req_str(i, "sheet-id")?)),
        ("range", json!(req_str(i, "range")?)),
    ]);
    if let Some(c) = json_array(i, "criteria", false)? {
        a.insert("criteria".into(), Value::Array(c));
    }
    Ok(a)
}

/// dws `buildUpdateFilterArgs`；`reject_empty`=true 用于 batch-update。
pub(crate) fn update_filter(i: &Obj, reject_empty: bool) -> DtResult<Obj> {
    fields(i, &["sheet-id", "criteria"])?;
    let sheet = req_str(i, "sheet-id")?;
    let c = json_array(i, "criteria", false)?.ok_or_else(|| e("criteria 必填"))?;
    if reject_empty && c.is_empty() {
        return Err(e("criteria 不能为空数组"));
    }
    Ok(obj(vec![
        ("sheetId", json!(sheet)),
        ("criteria", Value::Array(c)),
    ]))
}

pub(crate) fn create_filter_view(i: &Obj) -> DtResult<Obj> {
    fields(i, &["sheet-id", "name", "range", "criteria"])?;
    let mut a = obj(vec![
        ("sheetId", json!(req_str(i, "sheet-id")?)),
        ("name", json!(req_str(i, "name")?)),
        ("range", json!(req_str(i, "range")?)),
    ]);
    if let Some(c) = json_array(i, "criteria", false)? {
        a.insert("criteria".into(), Value::Array(c));
    }
    Ok(a)
}

fn sub(i: &Obj, keys: &[&str]) -> Obj {
    keys.iter()
        .map(|k| (k.to_string(), i.get(*k).cloned().unwrap_or(Value::Null)))
        .collect()
}

pub(crate) fn update_filter_view(i: &Obj) -> DtResult<Obj> {
    fields(
        i,
        &["sheet-id", "filter-view-id", "name", "range", "criteria"],
    )?;
    let mut a = object_delete(
        &sub(i, &["sheet-id", "filter-view-id"]),
        "filter-view-id",
        "filterViewId",
    )?;
    let mut updated = false;
    for k in ["name", "range"] {
        if let Some(v) = opt_str(i, k)? {
            a.insert(k.into(), json!(v));
            updated = true;
        }
    }
    if let Some(c) = json_array(i, "criteria", false)? {
        a.insert("criteria".into(), Value::Array(c));
        updated = true;
    }
    if !updated {
        return Err(e("name/range/criteria 至少指定一个"));
    }
    Ok(a)
}

pub(crate) fn create_float_image(i: &Obj) -> DtResult<Obj> {
    if i.contains_key("file") {
        return Err(e(
            "file 不支持进入 batch；请先执行 media-upload，再把返回的 resourceUrl 作为 src",
        ));
    }
    fields(
        i,
        &[
            "sheet-id", "src", "range", "width", "height", "offset-x", "offset-y",
        ],
    )?;
    let mut a = obj(vec![
        ("sheetId", json!(req_str(i, "sheet-id")?)),
        ("src", json!(req_str(i, "src")?)),
        ("range", json!(req_str(i, "range")?)),
        ("width", json!(strict_int(i, "width", 1, MAX_I32, true)?)),
        ("height", json!(strict_int(i, "height", 1, MAX_I32, true)?)),
    ]);
    for (k, m) in [("offset-x", "offsetX"), ("offset-y", "offsetY")] {
        if let Some(n) = strict_int(i, k, 0, MAX_I32, false)? {
            a.insert(m.into(), json!(n));
        }
    }
    Ok(a)
}

pub(crate) fn update_float_image(i: &Obj) -> DtResult<Obj> {
    if i.contains_key("file") {
        return Err(e(
            "file 不支持进入 batch；请先执行 media-upload，再把返回的 resourceUrl 作为 src",
        ));
    }
    fields(
        i,
        &[
            "sheet-id",
            "float-image-id",
            "src",
            "range",
            "width",
            "height",
            "offset-x",
            "offset-y",
        ],
    )?;
    let mut a = object_delete(
        &sub(i, &["sheet-id", "float-image-id"]),
        "float-image-id",
        "floatImageId",
    )?;
    let mut updated = false;
    for k in ["src", "range"] {
        if let Some(v) = opt_str(i, k)? {
            if v.trim().is_empty() {
                return Err(e(format!("{k} 不能为空")));
            }
            a.insert(k.into(), json!(v));
            updated = true;
        }
    }
    for (k, m) in [
        ("width", "width"),
        ("height", "height"),
        ("offset-x", "offsetX"),
        ("offset-y", "offsetY"),
    ] {
        let min = if k == "width" || k == "height" { 1 } else { 0 };
        if let Some(n) = strict_int(i, k, min, MAX_I32, false)? {
            a.insert(m.into(), json!(n));
            updated = true;
        }
    }
    if !updated {
        return Err(e("src/range/width/height/offset-x/offset-y 至少指定一个"));
    }
    Ok(a)
}

/* ---------------- batch-update 翻译 ---------------- */

/// dws `validateDropdownSourceRangeInput`。
pub(crate) fn validate_dropdown_source(sheet: &str, range: &str) -> DtResult<()> {
    if sheet.trim().is_empty() {
        return Err(e("--source-sheet-id 不能为空"));
    }
    let r = range.trim();
    if r.is_empty() {
        return Err(e("--source-range 不能为空"));
    }
    if r.contains('!') {
        return Err(e(
            "--source-range 不能包含工作表前缀；请通过 --source-sheet-id 指定来源工作表",
        ));
    }
    if r.starts_with('=') || r.contains(',') {
        return Err(e(
            "--source-range 必须是单一连续区域，不能是公式、表达式或多区域引用",
        ));
    }
    Ok(())
}

fn validate_batch_set_dropdown(i: &Obj) -> DtResult<()> {
    for k in ["source-colors", "colors"] {
        if i.contains_key(k) {
            return Err(e(format!(
                "set-dropdown: 顶层 {k} 不受支持；Inline 颜色请写入 options[].color，SourceRange 颜色写入暂不支持"
            )));
        }
    }
    let has_options = i.get("options").is_some_and(|v| !v.is_null());
    let sr = bstr(i, &["source-range"]);
    let ss = bstr(i, &["source-sheet-id"]);
    if has_options == !sr.is_empty() {
        return Err(e(
            "set-dropdown: options 与 source-range 必须且只能指定一个",
        ));
    }
    if sr.is_empty() != ss.is_empty() {
        return Err(e(
            "set-dropdown: source-range 与 source-sheet-id 必须同时指定",
        ));
    }
    if !sr.is_empty() {
        validate_dropdown_source(&ss, &sr)
            .map_err(|x| e(format!("set-dropdown: {}", x.message)))?;
    }
    Ok(())
}

pub(crate) type Builder = fn(&Obj) -> DtResult<Obj>;

/// batch-update 子操作名 → (MCP 工具, builder)。
pub(crate) fn dispatch(name: &str) -> Option<(&'static str, Builder)> {
    let f: (&'static str, Builder) = match name {
        "range clear" => ("clear_range", clear_range),
        "range update" => ("set_cell_range", set_cell_range),
        "merge-cells" => ("merge_range", merge_cells),
        "unmerge-cells" => ("unmerge_range", unmerge_cells),
        "range fill" => ("fill_range", fill_range),
        "range copy-to" => ("copy_range", copy_range),
        "add-dimension" => ("add_dimension", add_dimension),
        "delete-dimension" => ("delete_dimension", delete_dimension),
        "move-dimension" => ("move_dimension", move_dimension),
        "set-dropdown" => ("insert_dropdown_lists", set_dropdown),
        "delete-dropdown" => ("delete_dropdown_lists", delete_dropdown),
        "csv-put" => ("set_range_from_csv", csv_put),
        "delete-float-image" => ("delete_float_image", delete_float_image),
        "update-dimension" => ("update_dimension", update_dimension),
        "group-dimension" => ("group_dimension", group_dimension),
        "ungroup-dimension" => ("ungroup_dimension", ungroup_dimension),
        "range set-style" => ("set_cell_range", set_style),
        "replace" => ("replace_all", replace),
        "insert-dimension" => ("insert_dimension", insert_dimension),
        "range move-to" => ("move_range", move_range),
        "range sort" => ("sort_range", sort_range),
        "new" => ("create_sheet", create_sheet),
        "delete-sheet" => ("delete_sheet", sheet_id_only),
        "update" => ("update_sheet", |i| update_sheet(i, true)),
        "show-gridline" => ("set_gridline_visibility", |i| gridline(i, "visible")),
        "hide-gridline" => ("set_gridline_visibility", |i| gridline(i, "hidden")),
        "chart delete" => ("delete_float_chart", |i| {
            object_delete(i, "chart-id", "floatChartId")
        }),
        "pivot-table delete" => ("delete_pivot_table", |i| {
            object_delete(i, "pivot-table-id", "pivotTableId")
        }),
        "cond-format create" => ("create_cond_format", |i| cond_format(i, false)),
        "cond-format update" => ("update_cond_format", |i| cond_format(i, true)),
        "cond-format delete" => ("delete_cond_format", |i| {
            object_delete(i, "rule-id", "ruleId")
        }),
        "filter create" => ("create_filter", create_filter),
        "filter update" => ("update_filter", |i| update_filter(i, true)),
        "filter delete" => ("delete_filter", sheet_id_only),
        "filter-view create" => ("create_filter_view", create_filter_view),
        "filter-view update" => ("update_filter_view", update_filter_view),
        "filter-view delete" => ("delete_filter_view", |i| {
            object_delete(i, "filter-view-id", "filterViewId")
        }),
        "create-float-image" => ("create_float_image", create_float_image),
        "update-float-image" => ("update_float_image", update_float_image),
        _ => return None,
    };
    Some(f)
}

/// dws `translateBatchOp`：`{toolName:<CLI 命令名>, input:{kebab-case 参数}}` → `{toolName:<MCP 工具>, input}`。
/// 子操作里 csv-put 的 `csv` 不支持 `@文件` / `-`（不读本地文件），只做 `\r` / BOM 规范化。
pub(crate) fn translate_op(op: &Obj) -> DtResult<Value> {
    reject_unknown(op, "batch operation", &["toolName", "input"])?;
    let name = op
        .get("toolName")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| e("toolName 必须是非空字符串"))?;
    let input = match op.get("input") {
        None => return Err(e(format!("{name}: input 必须是 object"))),
        Some(Value::Object(m)) => m,
        Some(v) => {
            return Err(e(format!(
                "{name}: input 必须是 object，实际是 {}",
                go_type(v)
            )))
        }
    };
    let (tool, build) = dispatch(name).ok_or_else(|| {
        e(format!("unsupported toolName {name:?}: must be a CLI command name (e.g. \"range clear\", \"range update\", \"merge-cells\"). Run 'dws sheet batch-update --help' for the full list"))
    })?;
    if name == "set-dropdown" {
        validate_batch_set_dropdown(input)?;
    }
    if name == "csv-put" {
        if let Some(v) = input.get("auto-convert") {
            if !v.is_boolean() {
                return Err(e("csv-put: auto-convert 必须是布尔值 true 或 false"));
            }
        }
    }
    let args = build(input).map_err(|x| e(format!("{name}: {}", x.message)))?;
    Ok(json!({ "toolName": tool, "input": args }))
}

/// dws `buildBatchUpdateToolArgs`：`{nodeId, operationsJson, continueOnError?}`。
pub(crate) fn batch_update_args(node: &str, ops: &[Value], continue_on_error: bool) -> Value {
    let mut a = obj(vec![
        ("nodeId", json!(node)),
        (
            "operationsJson",
            json!(Value::Array(ops.to_vec()).to_string()),
        ),
    ]);
    if continue_on_error {
        a.insert("continueOnError".into(), json!(true));
    }
    Value::Object(a)
}

/// dws `splitSheetPrefixedRange`。
pub(crate) fn split_sheet_prefixed(rng: &str, idx: usize) -> DtResult<(String, String)> {
    let bad = || {
        e(format!(
            "--ranges[{idx}] ({rng:?}) 必须包含工作表前缀，格式为 \"SheetName!A1:B3\""
        ))
    };
    let i = rng.find('!').ok_or_else(bad)?;
    let s = rng[..i].trim();
    let r = rng[i + 1..].trim();
    if s.is_empty() || r.is_empty() {
        return Err(bad());
    }
    Ok((s.to_string(), r.to_string()))
}

/* ---------------- 样式（sheet_style.go） ---------------- */

pub(crate) const STYLE_FLAGS: &[&str] = &[
    "bg-color",
    "bg-colors-json",
    "border-styles-json",
    "font-color",
    "font-colors-json",
    "font-family",
    "font-line",
    "font-size",
    "font-sizes-json",
    "font-style",
    "font-weight",
    "font-weights-json",
    "h-align",
    "h-aligns-json",
    "number-format",
    "v-align",
    "v-aligns-json",
    "word-wrap",
];

/// dws `styleSpec`（字段为空 / 0 表示未设置）。
#[derive(Debug, Clone, Default)]
pub(crate) struct StyleSpec {
    pub bg_color: String,
    pub bg_colors_json: String,
    pub font_size: i64,
    pub font_sizes_json: String,
    pub h_align: String,
    pub h_aligns_json: String,
    pub v_align: String,
    pub v_aligns_json: String,
    pub font_color: String,
    pub font_colors_json: String,
    pub font_weight: String,
    pub font_weights_json: String,
    pub word_wrap: String,
    pub number_format: String,
    pub font_style: String,
    pub font_line: String,
    pub font_family: String,
    pub border_styles_json: String,
}

/// dws `parseA1Range`：返回 (行数, 列数)。
pub(crate) fn parse_a1_range(addr: &str) -> DtResult<(i64, i64)> {
    let addr = match addr.find('!') {
        Some(i) => &addr[i + 1..],
        None => addr,
    };
    let addr = addr.to_uppercase().trim().to_string();
    if addr.is_empty() {
        return Err(e("range 不能为空"));
    }
    let mut parts = addr.splitn(2, ':');
    let (mut c1, mut r1) = parse_a1_cell(parts.next().unwrap_or_default())?;
    let (mut c2, mut r2) = (c1, r1);
    if let Some(p) = parts.next() {
        (c2, r2) = parse_a1_cell(p)?;
    }
    if c2 < c1 {
        std::mem::swap(&mut c1, &mut c2);
    }
    if r2 < r1 {
        std::mem::swap(&mut r1, &mut r2);
    }
    Ok((r2 - r1 + 1, c2 - c1 + 1))
}

fn parse_a1_cell(s: &str) -> DtResult<(i64, i64)> {
    let bad = || e(format!("无效单元格地址: {s}"));
    let b = s.as_bytes();
    let mut i = 0;
    let mut col: i64 = 0;
    while i < b.len() && b[i].is_ascii_uppercase() {
        col = col
            .saturating_mul(26)
            .saturating_add((b[i] - b'A' + 1) as i64);
        i += 1;
    }
    if i == 0 || i == b.len() {
        return Err(bad());
    }
    let mut row: i64 = 0;
    for &c in &b[i..] {
        if !c.is_ascii_digit() {
            return Err(bad());
        }
        row = row.saturating_mul(10).saturating_add((c - b'0') as i64);
    }
    if row == 0 || col == 0 {
        return Err(bad());
    }
    Ok((col, row))
}

const BORDER_STYLES: &[&str] = &[
    "none",
    "dotted",
    "dashed",
    "solid",
    "medium",
    "thick",
    "double",
    "hair",
    "dashDotDot",
    "dashDot",
    "mediumDashDotDot",
    "slantDashDot",
    "mediumDashDot",
    "mediumDashed",
];

fn parse_border_styles(s: &str) -> DtResult<Option<Value>> {
    if s.is_empty() {
        return Ok(None);
    }
    let raw: Map<String, Value> =
        serde_json::from_str(s).map_err(|x| e(format!("--border-styles-json 解析失败: {x}")))?;
    if raw.is_empty() {
        return Err(e("--border-styles-json 不能为空对象"));
    }
    let mut out = Map::new();
    let mut edges: Vec<(&String, &Value)> = raw.iter().collect();
    edges.sort_by(|a, b| a.0.cmp(b.0));
    for (edge, spec) in edges {
        if !["top", "bottom", "left", "right"].contains(&edge.as_str()) {
            return Err(e(format!(
                "--border-styles-json 非法边名: {edge}（合法: top/bottom/left/right）"
            )));
        }
        let spec = match spec {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            _ => {
                return Err(e(format!(
                    "--border-styles-json 解析失败: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                    json_kind(spec)
                )))
            }
        };
        reject_unknown(&spec, "边框每条边", &["style", "color"])
            .map_err(|x| e(format!("--border-styles-json.{edge}: {}", x.message)))?;
        let style = match spec.get("style") {
            None | Some(Value::Null) => {
                return Err(e(format!("--border-styles-json.{edge} 缺少 style")))
            }
            Some(Value::String(s)) if s.is_empty() => {
                return Err(e(format!("--border-styles-json.{edge} 缺少 style")))
            }
            Some(Value::String(s)) => s.clone(),
            Some(v) => {
                return Err(e(format!(
                    "--border-styles-json.{edge}.style 必须是字符串，实际是 {}",
                    go_type(v)
                )))
            }
        };
        if !BORDER_STYLES.contains(&style.as_str()) {
            return Err(e(format!(
                "--border-styles-json.{edge}.style 非法: {style}（合法: solid/medium/thick/dashed/dotted/double/hair/none/...）"
            )));
        }
        let mut eo = Map::new();
        eo.insert("style".into(), json!(style));
        match spec.get("color") {
            None | Some(Value::Null) => {}
            Some(Value::String(c)) if c.is_empty() => {
                return Err(e(format!(
                    "--border-styles-json.{edge}.color 不能为空字符串（不需要颜色就整个省掉该字段）"
                )))
            }
            Some(Value::String(c)) => {
                eo.insert("color".into(), json!(c));
            }
            Some(v) => {
                return Err(e(format!(
                    "--border-styles-json.{edge}.color 必须是字符串，实际是 {}",
                    go_type(v)
                )))
            }
        }
        out.insert(edge.clone(), Value::Object(eo));
    }
    Ok(Some(Value::Object(out)))
}

enum Grid<T> {
    None,
    Scalar(T),
    Matrix(Vec<Vec<T>>),
}

fn str_grid(
    scalar: &str,
    json_s: &str,
    flag: &str,
    en: Option<&[&str]>,
    rows: i64,
    cols: i64,
) -> DtResult<Grid<String>> {
    if !scalar.is_empty() && !json_s.is_empty() {
        return Err(e(format!("--{flag} 与 --{flag}-json 不能同时指定")));
    }
    if !scalar.is_empty() {
        if let Some(en) = en {
            if !en.contains(&scalar) {
                return Err(e(format!("--{flag} 枚举非法: {scalar}")));
            }
        }
        return Ok(Grid::Scalar(scalar.to_string()));
    }
    if json_s.is_empty() {
        return Ok(Grid::None);
    }
    let m: Vec<Vec<String>> =
        serde_json::from_str(json_s).map_err(|x| e(format!("--{flag}-json 解析失败: {x}")))?;
    check_shape(&m, rows, cols, &format!("{flag}-json"))?;
    if let Some(en) = en {
        for row in &m {
            for v in row {
                if !v.is_empty() && !en.contains(&v.as_str()) {
                    return Err(e(format!("--{flag}-json 包含非法枚举值: {v}")));
                }
            }
        }
    }
    Ok(Grid::Matrix(m))
}

fn int_grid(scalar: i64, json_s: &str, flag: &str, rows: i64, cols: i64) -> DtResult<Grid<i64>> {
    if scalar != 0 && !json_s.is_empty() {
        return Err(e(format!("--{flag} 与 --{flag}-json 不能同时指定")));
    }
    if scalar != 0 {
        if scalar < 0 {
            return Err(e(format!("--{flag} 必须为正整数")));
        }
        return Ok(Grid::Scalar(scalar));
    }
    if json_s.is_empty() {
        return Ok(Grid::None);
    }
    let m: Vec<Vec<i64>> =
        serde_json::from_str(json_s).map_err(|x| e(format!("--{flag}-json 解析失败: {x}")))?;
    check_shape(&m, rows, cols, &format!("{flag}-json"))?;
    Ok(Grid::Matrix(m))
}

fn check_shape<T>(m: &[Vec<T>], rows: i64, cols: i64, flag: &str) -> DtResult<()> {
    let got_rows = m.len() as i64;
    let got_cols = m.iter().map(Vec::len).max().unwrap_or(0) as i64;
    if got_rows != rows || got_cols != cols {
        return Err(e(format!(
            "--{flag} 维度与 range 不一致：期望 {rows}×{cols}，实际 {got_rows}×{got_cols}"
        )));
    }
    Ok(())
}

impl Grid<String> {
    fn get(&self, i: usize, j: usize) -> Option<String> {
        match self {
            Grid::None => None,
            Grid::Scalar(s) => Some(s.clone()),
            Grid::Matrix(m) => m
                .get(i)
                .and_then(|r| r.get(j))
                .filter(|s| !s.is_empty())
                .cloned(),
        }
    }
    fn set(&self) -> bool {
        !matches!(self, Grid::None)
    }
}

impl Grid<i64> {
    fn get(&self, i: usize, j: usize) -> Option<i64> {
        match self {
            Grid::None => None,
            Grid::Scalar(s) => Some(*s),
            Grid::Matrix(m) => m
                .get(i)
                .and_then(|r| r.get(j))
                .filter(|n| **n != 0)
                .copied(),
        }
    }
}

/// dws `buildStyleCells`：按区域展开成 cells 二维数组（每格 `{cellStyles?, borderStyles?}`）。
pub(crate) fn build_style_cells(s: &StyleSpec, rows: i64, cols: i64) -> DtResult<Value> {
    if rows <= 0 || cols <= 0 {
        return Err(e("range 行列数必须大于 0"));
    }
    if rows > 1000 {
        return Err(e(format!("单次样式更新行数上限为 1000（当前 {rows} 行）")));
    }
    if rows * cols > 30000 {
        return Err(e(format!(
            "单次样式更新单元格总数上限为 30000（当前 {rows}×{cols}={}）",
            rows * cols
        )));
    }
    let bg = str_grid(&s.bg_color, &s.bg_colors_json, "bg-color", None, rows, cols)?;
    let size = int_grid(s.font_size, &s.font_sizes_json, "font-size", rows, cols)?;
    let h = str_grid(
        &s.h_align,
        &s.h_aligns_json,
        "h-align",
        Some(&["left", "center", "right", "general"]),
        rows,
        cols,
    )?;
    let v = str_grid(
        &s.v_align,
        &s.v_aligns_json,
        "v-align",
        Some(&["top", "middle", "bottom"]),
        rows,
        cols,
    )?;
    let fc = str_grid(
        &s.font_color,
        &s.font_colors_json,
        "font-color",
        None,
        rows,
        cols,
    )?;
    let fw = str_grid(
        &s.font_weight,
        &s.font_weights_json,
        "font-weight",
        Some(&["bold", "normal"]),
        rows,
        cols,
    )?;
    if !s.word_wrap.is_empty() && !["overflow", "clip", "autoWrap"].contains(&s.word_wrap.as_str())
    {
        return Err(e(format!(
            "--word-wrap 枚举非法: {}（合法值: overflow / clip / autoWrap）",
            s.word_wrap
        )));
    }
    if !s.font_style.is_empty() && !["normal", "italic"].contains(&s.font_style.as_str()) {
        return Err(e(format!(
            "--font-style 枚举非法: {}（合法值: normal / italic）",
            s.font_style
        )));
    }
    if !s.font_line.is_empty()
        && !["none", "underline", "line-through"].contains(&s.font_line.as_str())
    {
        return Err(e(format!(
            "--font-line 枚举非法: {}（合法值: none / underline / line-through）",
            s.font_line
        )));
    }
    let border = parse_border_styles(&s.border_styles_json)?;
    let any = bg.set()
        || !matches!(size, Grid::None)
        || h.set()
        || v.set()
        || fc.set()
        || fw.set()
        || !s.word_wrap.is_empty()
        || !s.number_format.is_empty()
        || !s.font_style.is_empty()
        || !s.font_line.is_empty()
        || !s.font_family.is_empty()
        || border.is_some();
    if !any {
        return Err(e("至少需要指定一个样式参数（--bg-color / --font-size / --h-align / --v-align / --font-color / --font-weight / --word-wrap / --number-format / --font-style / --font-line / --font-family / --border-styles-json 或对应的 *-json 形式）"));
    }
    let mut out = Vec::with_capacity(rows as usize);
    for i in 0..rows as usize {
        let mut row = Vec::with_capacity(cols as usize);
        for j in 0..cols as usize {
            let mut cs = Map::new();
            if let Some(x) = bg.get(i, j) {
                cs.insert("backgroundColor".into(), json!(x));
            }
            if let Some(x) = size.get(i, j) {
                cs.insert("fontSize".into(), json!(x));
            }
            if let Some(x) = h.get(i, j) {
                cs.insert("horizontalAlignment".into(), json!(x));
            }
            if let Some(x) = v.get(i, j) {
                cs.insert("verticalAlignment".into(), json!(x));
            }
            if let Some(x) = fc.get(i, j) {
                cs.insert("fontColor".into(), json!(x));
            }
            if let Some(x) = fw.get(i, j) {
                cs.insert("fontWeight".into(), json!(x));
            }
            if !s.word_wrap.is_empty() {
                cs.insert("wordWrap".into(), json!(s.word_wrap));
            }
            if !s.number_format.is_empty() {
                cs.insert("numberFormat".into(), json!(s.number_format));
            }
            if !s.font_style.is_empty() {
                cs.insert("fontStyle".into(), json!(s.font_style));
            }
            let (u, lt) = match s.font_line.as_str() {
                "underline" => (Some(true), Some(false)),
                "line-through" => (Some(false), Some(true)),
                "none" => (Some(false), Some(false)),
                _ => (None, None),
            };
            if let (Some(u), Some(lt)) = (u, lt) {
                cs.insert("textUnderline".into(), json!(u));
                cs.insert("textLineThrough".into(), json!(lt));
            }
            if !s.font_family.is_empty() {
                cs.insert("fontFamily".into(), json!(s.font_family));
            }
            let mut cell = Map::new();
            if !cs.is_empty() {
                cell.insert("cellStyles".into(), Value::Object(cs));
            }
            if let Some(b) = &border {
                cell.insert("borderStyles".into(), b.clone());
            }
            row.push(Value::Object(cell));
        }
        out.push(Value::Array(row));
    }
    Ok(Value::Array(out))
}

/// `--batch` 配置文件里的一项：Go 结构体反序列化（键名大小写不敏感）。
pub(crate) fn style_item_from_json(v: &Value) -> DtResult<(String, String, StyleSpec)> {
    let m = v.as_object().ok_or_else(|| {
        e(format!(
            "json: cannot unmarshal {} into Go value of type helpers.batchItem",
            json_kind(v)
        ))
    })?;
    let get = |k: &str| {
        m.iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(k))
            .map(|(_, v)| v)
    };
    let s = |k: &str| -> DtResult<String> {
        match get(k) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(x)) => Ok(x.clone()),
            Some(o) => Err(e(format!(
                "json: cannot unmarshal {} into Go struct field batchItem.{k} of type string",
                json_kind(o)
            ))),
        }
    };
    let font_size = match get("fontSize") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) if n.as_i64().is_some() => n.as_i64().unwrap_or(0),
        Some(o) => {
            return Err(e(format!(
                "json: cannot unmarshal {} into Go struct field batchItem.fontSize of type int",
                json_kind(o)
            )))
        }
    };
    let spec = StyleSpec {
        bg_color: s("bgColor")?,
        bg_colors_json: s("bgColorsJson")?,
        font_size,
        font_sizes_json: s("fontSizesJson")?,
        h_align: s("hAlign")?,
        h_aligns_json: s("hAlignsJson")?,
        v_align: s("vAlign")?,
        v_aligns_json: s("vAlignsJson")?,
        font_color: s("fontColor")?,
        font_colors_json: s("fontColorsJson")?,
        font_weight: s("fontWeight")?,
        font_weights_json: s("fontWeightsJson")?,
        word_wrap: s("wordWrap")?,
        number_format: s("numberFormat")?,
        font_style: s("fontStyle")?,
        font_line: s("fontLine")?,
        font_family: s("fontFamily")?,
        border_styles_json: s("borderStylesJson")?,
    };
    Ok((s("sheetId")?, s("range")?, spec))
}

/* ---------------- 单元格复合值校验（sheet_validate.go） ---------------- */

fn validate_style(style: &Obj, path: &str) -> DtResult<()> {
    let mut keys: Vec<&String> = style.keys().collect();
    keys.sort();
    for k in keys {
        let v = &style[k];
        match k.as_str() {
            "bold" | "italic" | "underline" | "strike" => {
                if !v.is_boolean() {
                    return Err(e(format!("{path}.{k} 必须为 boolean")));
                }
            }
            "color" => {
                if !v.is_string() {
                    return Err(e(format!("{path}.{k} 必须为字符串（如 \"#FF0000\"）")));
                }
            }
            "size" => {
                if !v.is_number() {
                    return Err(e(format!("{path}.{k} 必须为数字")));
                }
            }
            _ => {
                return Err(e(format!(
                    "{path} 含未知字段 {k:?}（合法字段: bold/italic/underline/strike/color/size）"
                )))
            }
        }
    }
    Ok(())
}

fn nonempty(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

fn validate_rich_item(item: &Obj, path: &str) -> DtResult<()> {
    let t = match item.get("type") {
        None => {
            return Err(e(format!(
                "{path}: 缺少 type 字段（合法值: text/link/attachment/image）"
            )))
        }
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(e(format!("{path}.type 必须为字符串"))),
    };
    let is_str = |k: &str| item.get(k).is_some_and(Value::is_string);
    match t {
        "text" => {
            if !is_str("text") {
                return Err(e(format!("{path}: type=text 必须包含 text 字符串字段")));
            }
        }
        "link" => {
            if !is_str("text") {
                return Err(e(format!(
                    "{path}: type=link 必须包含 text 字符串字段（显示文字）"
                )));
            }
            if !nonempty(item.get("link")) {
                return Err(e(format!(
                    "{path}: type=link 必须包含非空 link 字符串字段（超链接 URL）"
                )));
            }
        }
        "attachment" => {
            if !is_str("text") {
                return Err(e(format!(
                    "{path}: type=attachment 必须包含 text 字符串字段（显示文件名）"
                )));
            }
            if !nonempty(item.get("resourceId")) {
                return Err(e(format!("{path}: type=attachment 必须包含非空 resourceId 字符串字段（通过 dws sheet media-upload 获取）")));
            }
            if !nonempty(item.get("mimeType")) {
                return Err(e(format!(
                    "{path}: type=attachment 必须包含非空 mimeType 字符串字段"
                )));
            }
        }
        "image" => {
            if !nonempty(item.get("resourceId")) {
                return Err(e(format!("{path}: type=image 必须包含非空 resourceId 字符串字段（通过 dws sheet media-upload 获取）")));
            }
            if !nonempty(item.get("resourceUrl")) {
                return Err(e(format!(
                    "{path}: type=image 必须包含非空 resourceUrl 字符串字段"
                )));
            }
        }
        other => {
            return Err(e(format!(
                "{path}.type 非法值 {other:?}（合法值: text/link/attachment/image）"
            )))
        }
    }
    if let Some(st) = item.get("style") {
        if t != "text" && t != "link" {
            return Err(e(format!("{path}: style 字段仅 type=text / link 子项支持")));
        }
        let st = st
            .as_object()
            .ok_or_else(|| e(format!("{path}.style 必须为 object")))?;
        validate_style(st, &format!("{path}.style"))?;
    }
    Ok(())
}

fn validate_hyperlink(raw: &Value, path: &str) -> DtResult<()> {
    let h = match raw {
        Value::Null => return Ok(()),
        Value::Object(m) => m,
        _ => return Err(e(format!("{path} 必须为 object 或 null"))),
    };
    let t = match h.get("type") {
        None => {
            return Err(e(format!(
                "{path}: 缺少 type 字段（合法值: path / sheet / range / none）"
            )))
        }
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(e(format!("{path}.type 必须为字符串"))),
    };
    match t {
        "path" | "sheet" | "range" => {
            match h.get("link") {
                None => return Err(e(format!("{path}: 缺少 link 字段"))),
                Some(Value::String(s)) if !s.trim().is_empty() => {}
                Some(_) => return Err(e(format!("{path}.link 必须为非空字符串"))),
            }
            if h.get("text").is_some_and(|v| !v.is_string()) {
                return Err(e(format!("{path}.text 必须为字符串")));
            }
        }
        "none" => {}
        other => {
            return Err(e(format!(
                "{path}.type 非法值 {other:?}（合法值: path / sheet / range / none）"
            )))
        }
    }
    Ok(())
}

fn validate_data_validation(raw: &Value, path: &str) -> DtResult<()> {
    let dv = raw
        .as_object()
        .ok_or_else(|| e(format!("{path} 必须为 object")))?;
    let t = dv
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            e(format!(
                "{path}.type 必须为非空字符串（合法值: dropdown / checkbox / none）"
            ))
        })?;
    match t {
        "dropdown" => {
            let opts = dv.get("options").filter(|v| !v.is_null());
            let src = dv.get("sourceRange").filter(|v| !v.is_null());
            if opts.is_some() == src.is_some() {
                return Err(e(format!(
                    "{path}: type=dropdown 的 options 与 sourceRange 必须且只能包含一个"
                )));
            }
            if let Some(o) = opts {
                let arr = o
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| e(format!("{path}.options 必须为非空数组")))?;
                for (i, it) in arr.iter().enumerate() {
                    let m = it.as_object().ok_or_else(|| {
                        e(format!(
                            "{path}.options[{i}] 必须为 object（如 {{\"value\":\"选项\"}}）"
                        ))
                    })?;
                    if !nonempty(m.get("value")) {
                        return Err(e(format!("{path}.options[{i}].value 必须为非空字符串")));
                    }
                }
            } else if let Some(s) = src {
                let sr = s
                    .as_object()
                    .ok_or_else(|| e(format!("{path}.sourceRange 必须为 object")))?;
                if sr.contains_key("colors") {
                    return Err(e(format!("{path}.sourceRange.colors 暂不支持")));
                }
                let ne = |k: &str| {
                    sr.get(k)
                        .and_then(Value::as_str)
                        .is_some_and(|x| !x.trim().is_empty())
                };
                if !ne("sheetId") {
                    return Err(e(format!("{path}.sourceRange.sheetId 必须为非空字符串")));
                }
                if !ne("a1Notation") {
                    return Err(e(format!("{path}.sourceRange.a1Notation 必须为非空字符串")));
                }
            }
            if dv.get("enableMultiSelect").is_some_and(|v| !v.is_boolean()) {
                return Err(e(format!("{path}.enableMultiSelect 必须为 boolean")));
            }
        }
        "checkbox" => {
            if dv.get("checked").is_some_and(|v| !v.is_boolean()) {
                return Err(e(format!("{path}.checked 必须为 boolean")));
            }
        }
        "none" => {}
        other => {
            return Err(e(format!(
                "{path}.type 非法值 {other:?}（合法值: dropdown / checkbox / none）"
            )))
        }
    }
    Ok(())
}

/// dws `validateComplexValueCell`。
pub(crate) fn validate_complex_cell(cell: &Obj, path: &str) -> DtResult<()> {
    if let Some(dv) = cell.get("dataValidation") {
        validate_data_validation(dv, &format!("{path}.dataValidation"))?;
    }
    if let Some(h) = cell.get("hyperlink") {
        validate_hyperlink(h, &format!("{path}.hyperlink"))?;
    }
    let t = match cell.get("type") {
        None => {
            if cell.contains_key("dataValidation")
                || cell.contains_key("cellStyles")
                || cell.contains_key("hyperlink")
            {
                return Ok(());
            }
            return Err(e(format!(
                "{path}: 缺少 type 字段（合法值: text/richText）"
            )));
        }
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(e(format!("{path}.type 必须为字符串"))),
    };
    match t {
        "text" => {
            let mut cell_text = None;
            if let Some(tv) = cell.get("text") {
                cell_text = Some(tv.as_str().ok_or_else(|| {
                    e(format!("{path}.text 必须为字符串（text=\"\" 表示清空 cell）"))
                })?);
            }
            if let Some(st) = cell.get("style") {
                let st = st
                    .as_object()
                    .ok_or_else(|| e(format!("{path}.style 必须为 object")))?;
                validate_style(st, &format!("{path}.style"))?;
            }
            if let Some(Value::Object(h)) = cell.get("hyperlink") {
                if let (Some(ht), Some(ct)) = (h.get("text").and_then(Value::as_str), cell_text) {
                    if ht != ct {
                        return Err(e(format!(
                            "{path}.hyperlink.text 与 {path}.text 不一致，请只传 cell.text 或保持两者相同"
                        )));
                    }
                }
            }
        }
        "richText" => {
            if cell.contains_key("hyperlink") {
                return Err(e(format!("{path}: cell-level hyperlink 不能与 type=richText 同时使用；整格链接用 hyperlink，片段链接用 richText.texts[].type=link")));
            }
            let texts = match cell.get("texts") {
                None => return Err(e(format!("{path}: type=richText 必须包含 texts 数组"))),
                Some(Value::Array(a)) => a,
                Some(_) => return Err(e(format!("{path}.texts 必须为数组"))),
            };
            if texts.is_empty() {
                return Err(e(format!("{path}.texts 不能为空数组")));
            }
            for (i, it) in texts.iter().enumerate() {
                let m = it
                    .as_object()
                    .ok_or_else(|| e(format!("{path}.texts[{i}] 必须为 object")))?;
                validate_rich_item(m, &format!("{path}.texts[{i}]"))?;
            }
        }
        other => {
            return Err(e(format!("{path}.type 非法值 {other:?}（合法值: text / richText；不再支持 number/boolean/null，数字布尔请用 {{type:text,text:\"...\"}} 字符串形式）")))
        }
    }
    Ok(())
}

/// dws `range update` 的 `--values` 校验：二维数组，每格必须是对象（`{}` 表示保留原值）。
pub(crate) fn parse_update_values(raw: &str) -> DtResult<Vec<Value>> {
    let rows: Vec<Vec<Value>> =
        serde_json::from_str(raw).map_err(|x| e(format!("--values JSON 解析失败: {x}")))?;
    for (i, row) in rows.iter().enumerate() {
        for (j, cell) in row.iter().enumerate() {
            let path = format!("--values[{i}][{j}]");
            match cell {
                Value::Null => return Err(e(format!("{path}: 不支持 null，每个单元格必须是 {{type:text,...}}、{{type:richText,...}}、{{hyperlink:...}} 对象，或 {{}} 表示保留原值；运行 'dws sheet range update --help' 查看完整形态与示例"))),
                Value::Object(m) => {
                    if !m.is_empty() {
                        validate_complex_cell(m, &path)?;
                    }
                }
                other => return Err(e(format!("{path}: 不支持原始值 {}，每个单元格必须是 object（如 {{\"type\":\"text\",\"text\":\"...\"}}）；运行 'dws sheet range update --help' 查看完整形态与示例", go_fmt(other)))),
            }
        }
    }
    Ok(rows.into_iter().map(Value::Array).collect())
}
