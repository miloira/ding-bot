//! dws `internal/aitableprotocol` 中与仪表盘布局、图表模板、数据源配置相关的协议校验。
use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::common::{go_type, Obj};

pub(super) const GRID_V1: i64 = 12;
pub(super) const GRID_V2: i64 = 48;
pub(super) const ROOT_PARENT: &str = "root-responsive-layout";

/// dws `requiredLayoutInteger`。
pub(super) fn layout_int(layout: &Obj, key: &str) -> Result<i64, String> {
    let Some(v) = layout.get(key) else {
        return Err(format!("layout.{key} 是必填字段"));
    };
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            if n.as_u64().is_some() {
                return Err(format!("layout.{key} 必须是整数"));
            }
            let f = n.as_f64().unwrap_or(f64::NAN);
            const LIM: f64 = 9.223_372_036_854_776e18;
            if !f.is_finite() || f.trunc() != f || !(-LIM..LIM).contains(&f) {
                return Err(format!("layout.{key} 必须是整数"));
            }
            Ok(f as i64)
        }
        other => Err(format!("layout.{key} 必须是整数，got {}", go_type(other))),
    }
}

/// dws `ValidateRootChartLayout`：根布局 x/y/w/h 校验；非根 parentId 使用独立坐标系，直接拒绝。
pub(super) fn validate_root_layout(layout: &Obj, total: i64) -> Result<(), String> {
    if total != GRID_V1 && total != GRID_V2 {
        return Err(format!("不支持的 Dashboard 根布局列数 {total}"));
    }
    if let Some(parent) = layout.get("parentId").filter(|v| !v.is_null()) {
        let Value::String(p) = parent else {
            return Err("layout.parentId 必须是字符串".into());
        };
        if p != p.trim() {
            return Err("layout.parentId 不能包含首尾空白".into());
        }
        if !p.is_empty() && p != ROOT_PARENT {
            return Err(format!(
                "layout.parentId={p:?} 使用独立容器坐标系，DWS 无法用根布局 12/48 列安全校验"
            ));
        }
    }
    let x = layout_int(layout, "x")?;
    let y = layout_int(layout, "y")?;
    let w = layout_int(layout, "w")?;
    let h = layout_int(layout, "h")?;
    if x < 0 || y < 0 {
        return Err("layout.x 和 layout.y 必须是非负整数".into());
    }
    if w <= 0 || h <= 0 {
        return Err("layout.w 和 layout.h 必须是正整数".into());
    }
    if x > total - w {
        return Err(format!(
            "layout 超出 Dashboard 根网格：totalColumns={total}, x={x}, w={w}, x+w={}",
            x.saturating_add(w)
        ));
    }
    Ok(())
}

fn is_number_two(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Number(n)) if n.as_f64() == Some(2.0))
}

/// dws `ResolveDashboardRootColumns`：先核对 Base/Dashboard 身份；应用模式 48 列；
/// 普通模式要求 `meta.schemaVersionTypeVerified=true`，schemaVersion 为 JSON number 2 时 48 列，否则 12 列。
pub(super) fn resolve_root_columns(
    payload: &Value,
    base_id: &str,
    dashboard_id: &str,
    is_app_mode: bool,
) -> Result<i64, String> {
    let Some(Value::Object(data)) = payload.get("data") else {
        return Err("get_dashboard 返回缺少 data 对象，无法验证根布局协议".into());
    };
    if !matches!(data.get("baseId"), Some(Value::String(s)) if s == base_id) {
        return Err("get_dashboard 返回的 data.baseId 与请求不一致".into());
    }
    if !matches!(data.get("dashboardId"), Some(Value::String(s)) if s == dashboard_id) {
        return Err("get_dashboard 返回的 data.dashboardId 与请求不一致".into());
    }
    if is_app_mode {
        return Ok(GRID_V2);
    }
    let Some(Value::Object(meta)) = data.get("meta") else {
        return Err("get_dashboard 返回缺少 data.meta 对象，无法验证根布局协议".into());
    };
    if meta.get("schemaVersionTypeVerified") != Some(&Value::Bool(true)) {
        return Err(
            "data.meta.schemaVersionTypeVerified 必须为 true，无法安全判断 12/48 列".into(),
        );
    }
    if is_number_two(meta.get("schemaVersion")) {
        Ok(GRID_V2)
    } else {
        Ok(GRID_V1)
    }
}

fn issue(chart_id: &str, other: &str, code: &str, message: impl Into<String>) -> Value {
    let mut m = Map::new();
    m.insert("chartId".into(), json!(chart_id));
    if !other.is_empty() {
        m.insert("otherId".into(), json!(other));
    }
    m.insert("code".into(), json!(code));
    m.insert("message".into(), json!(message.into()));
    Value::Object(m)
}

fn item_id(item: &Obj) -> String {
    match item.get("i") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// dws `DiagnoseRootLayout`：越界、重复、已声明 minW/minH 与重叠。
pub(super) fn diagnose_root_layout(items: &[Obj], columns: i64) -> Vec<Value> {
    struct Rect {
        id: String,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
    }
    let mut issues = Vec::new();
    let mut valid: Vec<Rect> = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let id = item_id(item);
        if id.is_empty() || seen.contains(&id) {
            issues.push(issue(&id, "", "invalid_identity", "布局 ID 缺失或重复"));
            continue;
        }
        seen.insert(id.clone());
        if let Err(e) = validate_root_layout(item, columns) {
            issues.push(issue(&id, "", "invalid_geometry", e));
            continue;
        }
        let x = layout_int(item, "x").unwrap_or(0);
        let y = layout_int(item, "y").unwrap_or(0);
        let w = layout_int(item, "w").unwrap_or(0);
        let h = layout_int(item, "h").unwrap_or(0);
        for dim in ["minW", "minH"] {
            let size = if dim == "minH" { h } else { w };
            if !item.contains_key(dim) {
                continue;
            }
            match layout_int(item, dim) {
                Ok(min) if min > 0 => {
                    if size < min {
                        issues.push(issue(
                            &id,
                            "",
                            "below_minimum",
                            format!("{dim}={min}，实际尺寸 {size}"),
                        ));
                    }
                }
                _ => issues.push(issue(
                    &id,
                    "",
                    "invalid_constraint",
                    format!("{dim} 必须是正整数"),
                )),
            }
        }
        for prev in &valid {
            let vertical = (y >= prev.y && y - prev.y < prev.h) || (prev.y >= y && prev.y - y < h);
            if x < prev.x + prev.w && prev.x < x + w && vertical {
                issues.push(issue(&id, &prev.id, "overlap", "根布局卡片重叠"));
            }
        }
        valid.push(Rect { id, x, y, w, h });
    }
    issues
}

/// dws `DiagnoseChartMinimumSizes`：只按已核实类型（BAR/LINE/HISTOGRAM/PIE/SUMMARY）提示最小尺寸。
pub(super) fn diagnose_chart_minimum_sizes(
    items: &[Obj],
    charts: &[Obj],
    columns: i64,
) -> (Vec<Value>, Vec<String>) {
    let mut issues = Vec::new();
    let mut checked = Vec::new();
    if columns != GRID_V1 && columns != GRID_V2 {
        return (issues, checked);
    }
    let mut types: HashMap<String, String> = HashMap::new();
    let mut seen = HashSet::new();
    for c in charts {
        let id = match c.get("chartId") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let kind = match c.get("chartType") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        if id.is_empty() {
            continue;
        }
        if seen.contains(&id) {
            types.remove(&id);
            continue;
        }
        seen.insert(id.clone());
        types.insert(id, kind);
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for it in items {
        *counts.entry(item_id(it)).or_default() += 1;
    }
    for it in items {
        let id = item_id(it);
        if id.is_empty()
            || counts.get(&id) != Some(&1)
            || validate_root_layout(it, columns).is_err()
        {
            continue;
        }
        let kind = types.get(&id).cloned().unwrap_or_default();
        let (mut min_w, mut min_h) = match kind.as_str() {
            "BAR" | "LINE" | "HISTOGRAM" | "PIE" => (3, 4),
            "SUMMARY" => (2, 4),
            _ => continue,
        };
        if columns == GRID_V2 {
            min_w *= 4;
            if kind == "SUMMARY" {
                min_h = 8;
            } else {
                min_h *= 3;
            }
        }
        checked.push(id.clone());
        let w = layout_int(it, "w").unwrap_or(0);
        let h = layout_int(it, "h").unwrap_or(0);
        if w < min_w || h < min_h {
            issues.push(issue(
                &id,
                "",
                "below_type_minimum",
                format!("{kind} 最小尺寸 {min_w}x{min_h}，实际 {w}x{h}；仅提示，不自动调整布局"),
            ));
        }
    }
    (issues, checked)
}

/// dws `CompareRootLayout`：按 ID 与几何比较完整声明设计。
pub(super) fn compare_root_layout(
    actual: &[Obj],
    expected: &[Obj],
    columns: i64,
) -> Result<Vec<Value>, String> {
    let mut want: HashMap<String, &Obj> = HashMap::new();
    for it in expected {
        let id = item_id(it);
        if id.is_empty() || want.contains_key(&id) {
            return Err("expected-layout 的 i 必须非空且唯一".into());
        }
        validate_root_layout(it, columns)?;
        want.insert(id, it);
    }
    let mut issues = Vec::new();
    let mut seen = HashSet::new();
    for it in actual {
        let id = item_id(it);
        if seen.contains(&id) {
            issues.push(issue(&id, "", "design_duplicate", "实际布局 ID 重复"));
            continue;
        }
        seen.insert(id.clone());
        let Some(design) = want.get(&id) else {
            issues.push(issue(&id, "", "design_extra", "实际布局含设计外卡片"));
            continue;
        };
        for key in ["x", "y", "w", "h"] {
            let exp = layout_int(design, key).unwrap_or(0);
            match layout_int(it, key) {
                Ok(got) if got == exp => {}
                _ => issues.push(issue(
                    &id,
                    "",
                    "design_geometry",
                    format!("{key} 与设计不符"),
                )),
            }
        }
        if let Err(e) = validate_root_layout(it, columns) {
            issues.push(issue(&id, "", "design_invalid", e));
        }
    }
    for it in expected {
        let id = item_id(it);
        if !seen.contains(&id) {
            issues.push(issue(&id, "", "design_missing", "设计卡片未出现在实际布局"));
        }
    }
    Ok(issues)
}

/// dws `LayoutRegion`（严格解码：未知字段报错；null 按零值）。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LayoutRegion {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    x: Option<i64>,
    #[serde(default)]
    y: Option<i64>,
    #[serde(default)]
    w: Option<i64>,
    #[serde(default)]
    h: Option<i64>,
    #[serde(default, rename = "chartIds")]
    chart_ids: Option<Vec<Option<String>>>,
}

/// dws `CheckLayoutRegions`：逐列区间并集判断覆盖，不累加重叠面积。
pub(super) fn check_layout_regions(
    items: &[Obj],
    regions: &[LayoutRegion],
    columns: i64,
) -> Result<Vec<Value>, String> {
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    let mut identities: HashMap<String, usize> = HashMap::new();
    for it in items {
        *identities.entry(item_id(it)).or_default() += 1;
    }
    for r in regions {
        let rid = r.id.clone().unwrap_or_default();
        let (rx, ry, rw, rh) = (
            r.x.unwrap_or(0),
            r.y.unwrap_or(0),
            r.w.unwrap_or(0),
            r.h.unwrap_or(0),
        );
        if rid.is_empty()
            || seen.contains(&rid)
            || rx < 0
            || ry < 0
            || rw <= 0
            || rh <= 0
            || rw > columns
            || rx > columns - rw
        {
            return Err("regions 的 id 必须唯一，坐标非负、宽高为正且位于根网格".into());
        }
        seen.insert(rid.clone());
        let mut selected = HashSet::new();
        for id in r.chart_ids.iter().flatten() {
            let id = id.clone().unwrap_or_default();
            if id.is_empty() || selected.contains(&id) {
                return Err("regions.chartIds 必须为不同的非空 ID".into());
            }
            selected.insert(id);
        }
        let mut covered = true;
        let mut uncovered: Vec<i64> = Vec::new();
        for column in rx..rx + rw {
            let mut intervals: Vec<(i64, i64)> = Vec::new();
            for it in items {
                let id = item_id(it);
                if id.is_empty() || identities.get(&id) != Some(&1) {
                    continue;
                }
                if !selected.is_empty() && !selected.contains(&id) {
                    continue;
                }
                if validate_root_layout(it, columns).is_err() {
                    continue;
                }
                let x = layout_int(it, "x").unwrap_or(0);
                let w = layout_int(it, "w").unwrap_or(0);
                if column < x || column >= x + w {
                    continue;
                }
                let y = layout_int(it, "y").unwrap_or(0);
                let h = layout_int(it, "h").unwrap_or(0);
                let (mut start, mut end) = (0, 0);
                if y >= ry {
                    start = y - ry;
                    if start >= rh {
                        continue;
                    }
                    end = start + h.min(rh - start);
                } else {
                    let offset = ry - y;
                    if offset < h {
                        end = rh.min(h - offset);
                    }
                }
                if end > start {
                    intervals.push((start, end));
                }
            }
            intervals.sort_by_key(|p| p.0);
            let mut until = 0;
            for (s, e) in intervals {
                if s > until {
                    break;
                }
                until = until.max(e);
            }
            if until < rh {
                covered = false;
                uncovered.push(column);
            }
        }
        results.push(json!({ "id": rid, "covered": covered, "uncoveredColumns": uncovered }));
    }
    Ok(results)
}

/// dws `SupportsChartComponentContract`：版本、versionBinding 与每个类型的 schema / schemaDigest。
pub(super) fn supports_component_contract(data: &Obj, version: &str, types: &[String]) -> bool {
    let empty = Map::new();
    let contracts = data
        .get("contracts")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let validation = contracts
        .get("validation")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    if !matches!(contracts.get("version"), Some(Value::String(v)) if v == version)
        || validation.get("versionBinding") != Some(&Value::Bool(true))
    {
        return false;
    }
    let by_type = contracts
        .get("byType")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    types.iter().all(|t| {
        let entry = by_type.get(t).and_then(Value::as_object).unwrap_or(&empty);
        let schema_ok = entry
            .get("schema")
            .and_then(Value::as_object)
            .map(|m| !m.is_empty())
            .unwrap_or(false);
        let digest_ok =
            matches!(entry.get("schemaDigest"), Some(Value::String(s)) if !s.is_empty());
        schema_ok && digest_ok
    })
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// dws `ParseJSONC`：去掉字符串外的注释和尾随逗号，不修复其它非法 JSON。
pub(super) fn parse_jsonc(raw: &str) -> Result<Obj, String> {
    if raw.len() > 8 << 20 {
        return Err("JSONC 模板超过 8 MiB".into());
    }
    let mut data = raw.as_bytes().to_vec();
    let n = data.len();
    let (mut in_str, mut esc) = (false, false);
    let mut i = 0;
    while i < n {
        if in_str {
            if esc {
                esc = false;
            } else if data[i] == b'\\' {
                esc = true;
            } else if data[i] == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if data[i] == b'"' {
            in_str = true;
            i += 1;
            continue;
        }
        if data[i] != b'/' || i + 1 >= n {
            i += 1;
            continue;
        }
        match data[i + 1] {
            b'/' => {
                while i < n && data[i] != b'\n' && data[i] != b'\r' {
                    data[i] = b' ';
                    i += 1;
                }
            }
            b'*' => {
                let start = i;
                let mut end = i + 2;
                while end + 1 < n && !(data[end] == b'*' && data[end + 1] == b'/') {
                    end += 1;
                }
                if end + 1 >= n {
                    return Err(format!("JSONC 注释未闭合（位置 {start}）"));
                }
                while i <= end + 1 {
                    if data[i] != b'\n' && data[i] != b'\r' {
                        data[i] = b' ';
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    let (mut in_str, mut esc) = (false, false);
    for i in 0..n {
        if in_str {
            if esc {
                esc = false;
            } else if data[i] == b'\\' {
                esc = true;
            } else if data[i] == b'"' {
                in_str = false;
            }
            continue;
        }
        if data[i] == b'"' {
            in_str = true;
            continue;
        }
        if data[i] == b',' {
            let mut p = i as isize - 1;
            while p >= 0 && is_ws(data[p as usize]) {
                p -= 1;
            }
            if p < 0 || b"[{,:".contains(&data[p as usize]) {
                continue;
            }
            let mut j = i + 1;
            while j < n && is_ws(data[j]) {
                j += 1;
            }
            if j < n && (data[j] == b'}' || data[j] == b']') {
                data[i] = b' ';
            }
        }
    }
    let v: Value = serde_json::from_slice(&data).map_err(|e| format!("JSONC 模板解析失败: {e}"))?;
    match v {
        Value::Object(m) => Ok(m),
        Value::Null => Err("JSONC 模板必须是对象".into()),
        other => Err(format!(
            "JSONC 模板解析失败: 不能把 {} 解析为对象",
            go_type(&other)
        )),
    }
}

/// dws `ProjectChartTemplates`（输入已解析为对象）：只保留请求的已发布类型；未知或重复类型报错。
pub(super) fn project_templates_from(all: &Obj, types: &[String]) -> Result<Obj, String> {
    if types.is_empty() {
        return Err("至少指定一个图表类型".into());
    }
    let mut selected = Map::new();
    for name in types {
        let name = name.trim();
        let ok = matches!(all.get(name), Some(Value::Object(c)) if matches!(c.get("chartType"), Some(Value::String(t)) if t == name));
        if !ok {
            return Err(format!("模板没有合法的图表类型 {name:?}"));
        }
        if selected.contains_key(name) {
            return Err(format!("重复的图表类型 {name:?}"));
        }
        selected.insert(name.to_string(), all[name].clone());
    }
    Ok(selected)
}

/// dws `ProjectChartTemplates`（JSONC 文本）。
pub(super) fn project_templates(raw: &str, types: &[String]) -> Result<Obj, String> {
    let all = parse_jsonc(raw)?;
    project_templates_from(&all, types)
}

/// dws `ProjectChartTemplateResponse`：返回 (结果, 非阻断诊断)。documentation 异常时整体丢弃并给出诊断。
pub(super) fn project_template_response(
    body: &Obj,
    types: &[String],
    include_schema: bool,
) -> Result<(Obj, String), String> {
    let mut configs = Map::new();
    for name in types {
        let name = name.trim();
        configs.insert(
            name.to_string(),
            body.get(name).cloned().unwrap_or(Value::Null),
        );
    }
    let templates = project_templates_from(&configs, types)?;
    let mut result = Map::new();
    result.insert("templates".into(), Value::Object(templates.clone()));
    if include_schema {
        if let Some(v) = body.get("contracts") {
            let Value::Object(c) = v else {
                return Err("contracts 必须是对象，不能忽略契约错误后继续写入".into());
            };
            result.insert("contracts".into(), Value::Object(c.clone()));
        }
    }
    let Some(doc) = body.get("documentation") else {
        return Ok((result, String::new()));
    };
    let Value::Object(doc) = doc else {
        return Ok((result, "documentation 必须是对象".into()));
    };
    let common = match doc.get("common") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
        _ => return Ok((result, "documentation.common 必须是非空字符串".into())),
    };
    let Some(Value::Object(by_type)) = doc.get("byType") else {
        return Ok((result, "documentation.byType 必须是对象".into()));
    };
    let mut selected = Map::new();
    for name in templates.keys() {
        match by_type.get(name) {
            Some(Value::String(t)) if !t.trim().is_empty() => {
                selected.insert(name.clone(), Value::String(t.clone()));
            }
            _ => {
                return Ok((
                    result,
                    "documentation.byType 必须包含每个请求类型的非空字符串说明".into(),
                ))
            }
        }
    }
    result.insert(
        "documentation".into(),
        json!({ "common": common, "byType": Value::Object(selected) }),
    );
    Ok((result, String::new()))
}

/// dws `DatasourceSourceConfig`：要求明确成功的 OA 配置，原样返回 sourceConfig 字符串。
pub(super) fn datasource_source_config(payload: &Value) -> Result<String, String> {
    let ok_status = matches!(payload.get("status"), Some(Value::String(s)) if s == "success");
    let has_error = payload.get("error").map(|e| !e.is_null()).unwrap_or(false);
    if !ok_status || has_error {
        return Err("get_datasource_config 未返回明确成功的配置响应".into());
    }
    let Some(Value::Object(data)) = payload.get("data") else {
        return Err("get_datasource_config 未返回可确认的 OA 数据源配置".into());
    };
    if !matches!(data.get("datasourceType"), Some(Value::String(s)) if s == "OA") {
        return Err("get_datasource_config 未返回可确认的 OA 数据源配置".into());
    }
    let bad = "get_datasource_config 的 sourceConfig 必须是非空 JSON 对象字符串";
    let Some(Value::String(raw)) = data.get("sourceConfig") else {
        return Err(bad.into());
    };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) if !m.is_empty() => Ok(raw.clone()),
        _ => Err(bad.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(v: Value) -> Obj {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn root_layout_rules() {
        assert!(validate_root_layout(&o(json!({"x":0,"y":0,"w":12,"h":4})), 12).is_ok());
        assert!(validate_root_layout(&o(json!({"x":1,"y":0,"w":12,"h":4})), 12).is_err());
        assert!(validate_root_layout(&o(json!({"x":36,"y":0,"w":12,"h":4})), 48).is_ok());
        assert!(validate_root_layout(&o(json!({"x":0,"y":0,"w":1.5,"h":4})), 48).is_err());
        assert!(validate_root_layout(&o(json!({"x":0,"y":0,"w":2.0,"h":4})), 48).is_ok());
        assert!(
            validate_root_layout(&o(json!({"x":0,"y":0,"w":2,"h":4,"parentId":"tab1"})), 48)
                .is_err()
        );
        assert!(validate_root_layout(
            &o(json!({"x":0,"y":0,"w":2,"h":4,"parentId":ROOT_PARENT})),
            48
        )
        .is_ok());
        assert!(validate_root_layout(&o(json!({"x":0,"y":0,"w":2,"h":4})), 24).is_err());
    }

    #[test]
    fn columns_from_schema_version() {
        let p = |v: Value| json!({"data":{"baseId":"B","dashboardId":"D","meta":{"schemaVersion":v,"schemaVersionTypeVerified":true}}});
        assert_eq!(resolve_root_columns(&p(json!(2)), "B", "D", false), Ok(48));
        assert_eq!(
            resolve_root_columns(&p(json!("2")), "B", "D", false),
            Ok(12)
        );
        assert!(resolve_root_columns(&p(json!(2)), "B", "X", false).is_err());
        let unverified =
            json!({"data":{"baseId":"B","dashboardId":"D","meta":{"schemaVersion":2}}});
        assert!(resolve_root_columns(&unverified, "B", "D", false).is_err());
        assert_eq!(resolve_root_columns(&unverified, "B", "D", true), Ok(48));
    }

    #[test]
    fn jsonc_and_projection() {
        let raw = "{\n // 注释\n \"LINE\": {\"chartType\":\"LINE\", \"url\":\"http://x//y\",}, /* 块 */\n \"PIE\": {\"chartType\":\"PIE\"},\n}";
        let all = parse_jsonc(raw).unwrap();
        assert_eq!(all["LINE"]["url"], "http://x//y");
        let t = project_templates(raw, &["PIE".into()]).unwrap();
        assert!(t.contains_key("PIE") && !t.contains_key("LINE"));
        assert!(project_templates(raw, &["BAR".into()]).is_err());
        assert!(project_templates(raw, &["PIE".into(), "PIE".into()]).is_err());
        assert!(parse_jsonc("{/* x").is_err());
    }

    #[test]
    fn diagnose_overlap_and_regions() {
        let items = vec![
            o(json!({"i":"a","x":0,"y":0,"w":6,"h":4})),
            o(json!({"i":"b","x":3,"y":2,"w":6,"h":4})),
        ];
        let issues = diagnose_root_layout(&items, 12);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["code"], "overlap");
        assert_eq!(issues[0]["otherId"], "a");
        let regions: Vec<LayoutRegion> =
            serde_json::from_value(json!([{"id":"r","x":0,"y":0,"w":9,"h":4}])).unwrap();
        let r = check_layout_regions(&items, &regions, 12).unwrap();
        assert_eq!(r[0]["covered"], false);
        assert_eq!(r[0]["uncoveredColumns"], json!([6, 7, 8]));
        assert!(serde_json::from_value::<Vec<LayoutRegion>>(json!([{"id":"r","z":1}])).is_err());
    }
}
