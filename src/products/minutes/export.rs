//! `+export-pack` 的签名凭据清理与发布前扫描（移植自 dws `internal/shortcut/minutes/export_summary.go`）。

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

const REMOVED_URL: &str = "[signed-url-removed]";
const REMOVED_CREDENTIAL: &str = "[credential-removed]";

fn url_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"(?i)https?://[^\s<>"'()]+"#).unwrap())
}

fn key_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)^(ossaccesskeyid|signature|security-token|x-oss-(signature|credential|security-token)|x-amz-(signature|credential|security-token))$").unwrap()
    })
}

fn assignment_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)(ossaccesskeyid|signature|security-token|x-oss-(signature|credential|security-token)|x-amz-(signature|credential|security-token))\s*=").unwrap()
    })
}

/// Go `html.UnescapeString` 的常用子集（命名实体 amp/lt/gt/quot/apos 与数字实体）。
pub(super) fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find(';').filter(|&e| e <= 12);
        let decoded = end.and_then(|e| {
            let ent = &tail[1..e];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &tail[len..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Go `url.QueryUnescape`：`+` → 空格，`%XX` 解码；格式错误返回 None。
fn query_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let h = b.get(i + 1..i + 3)?;
                let v = u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?;
                out.push(v);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[derive(Default)]
struct Redactions {
    count: usize,
}

impl Redactions {
    fn text(&mut self, text: &str) -> String {
        url_re()
            .replace_all(text, |c: &regex::Captures| {
                let raw = &c[0];
                let Some(q) = raw.find('?') else {
                    return raw.to_string();
                };
                let query = html_unescape(&raw[q + 1..]);
                for part in query.split('&') {
                    let key = part.split('=').next().unwrap_or_default();
                    match query_unescape(key) {
                        None => {
                            self.count += 1;
                            return REMOVED_URL.to_string();
                        }
                        Some(k) if key_re().is_match(&k) => {
                            self.count += 1;
                            return REMOVED_URL.to_string();
                        }
                        _ => {}
                    }
                }
                raw.to_string()
            })
            .into_owned()
    }

    fn value(&mut self, v: &mut Value) {
        match v {
            Value::String(s) => {
                let t = s.trim();
                if t.starts_with('{') || t.starts_with('[') {
                    if let Ok(mut nested) = serde_json::from_str::<Value>(s) {
                        let before = self.count;
                        self.value(&mut nested);
                        if self.count != before {
                            *s = serde_json::to_string(&nested).unwrap_or_default();
                            return;
                        }
                    }
                }
                let cleaned = self.text(s);
                *s = cleaned;
            }
            Value::Array(a) => a.iter_mut().for_each(|x| self.value(x)),
            Value::Object(m) => {
                for (k, child) in m.iter_mut() {
                    if key_re().is_match(k) {
                        if child.as_str() != Some(REMOVED_CREDENTIAL) {
                            *child = Value::String(REMOVED_CREDENTIAL.into());
                            self.count += 1;
                        }
                    } else {
                        self.value(child);
                    }
                }
            }
            _ => {}
        }
    }
}

/// 清理一个产物里的签名链接与凭据字段，返回（清理后的值，替换次数）。
pub(super) fn sanitize(v: &Value) -> (Value, usize) {
    let mut clean = v.clone();
    let mut r = Redactions::default();
    r.value(&mut clean);
    (clean, r.count)
}

fn contains_credentials(v: &Value) -> bool {
    match v {
        Value::String(s) => {
            let mut r = Redactions::default();
            let mut x = Value::String(s.clone());
            r.value(&mut x);
            r.count > 0 || assignment_re().is_match(&html_unescape(s))
        }
        Value::Array(a) => a.iter().any(contains_credentials),
        Value::Object(m) => m.iter().any(|(k, child)| {
            contains_credentials(&Value::String(k.clone()))
                || (key_re().is_match(k) && child.as_str() != Some(REMOVED_CREDENTIAL))
                || contains_credentials(child)
        }),
        _ => false,
    }
}

/// 发布前扫描临时目录：只允许预期文件，拒绝符号链接，文本 / JSON 里不能残留凭据。
pub(super) fn scan(dir: &Path, artifacts: &[String], include_media: bool) -> Result<(), String> {
    let mut allowed = vec!["manifest.json".to_string()];
    for a in artifacts {
        allowed.push(format!(
            "{a}{}",
            if a == "summary" { ".md" } else { ".json" }
        ));
    }
    scan_dir(dir, dir, &allowed, include_media)
}

fn scan_dir(root: &Path, dir: &Path, allowed: &[String], media: bool) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|_| "export credential scan failed".to_string())?;
    for entry in rd {
        let entry = entry.map_err(|_| "export credential scan failed".to_string())?;
        let ft = entry
            .file_type()
            .map_err(|_| "export credential scan failed".to_string())?;
        let path = entry.path();
        if ft.is_symlink() {
            return Err("export credential scan rejected symlink".into());
        }
        if ft.is_dir() {
            scan_dir(root, &path, allowed, media)?;
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|_| "export credential scan failed".to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if media && rel.starts_with("media/") {
            continue;
        }
        if !allowed.contains(&rel) {
            return Err("export credential scan rejected unexpected file".into());
        }
        let raw = std::fs::read(&path)
            .map_err(|_| "export credential scan cannot read artifact".to_string())?;
        let value = if rel.ends_with(".json") {
            serde_json::from_slice::<Value>(&raw)
                .map_err(|_| "export credential scan found invalid JSON".to_string())?
        } else {
            Value::String(String::from_utf8_lossy(&raw).into_owned())
        };
        if contains_credentials(&value) {
            return Err("export credential scan found sensitive content".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_signed_links_only() {
        let (v, n) = sanitize(&json!({
            "a": "see https://x.oss.com/f.mp3?OSSAccessKeyId=k&Signature=s and https://ok.com/p?x=1",
            "Signature": "zzz",
            "nested": "{\"u\":\"https://h/x?security-token=1\"}"
        }));
        assert_eq!(n, 3);
        assert!(v["a"].as_str().unwrap().contains(REMOVED_URL));
        assert!(v["a"].as_str().unwrap().contains("https://ok.com/p?x=1"));
        assert_eq!(v["Signature"], REMOVED_CREDENTIAL);
        assert!(v["nested"].as_str().unwrap().contains(REMOVED_URL));
        assert!(!contains_credentials(&v));
        assert!(contains_credentials(&json!("x-oss-signature = abc")));
        assert_eq!(html_unescape("a&amp;b&#39;c&zz;"), "a&b'c&zz;");
    }
}
