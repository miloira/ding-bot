//! 配置目录、MCP 基地址、各产品 MCP 端点。
//!
//! 移植自 dws：`internal/app/config.go`、`pkg/config/constants.go`、
//! `internal/syncdata/endpoints.go`、`internal/app/direct_runtime.go`。

use std::path::{Path, PathBuf};

/// 国内默认 MCP 基地址。
pub const MCP_BASE_CN: &str = "https://mcp.dingtalk.com";
/// 国际版 MCP 基地址。
pub const MCP_BASE_INTL: &str = "https://mcp.dingtalk.io";
/// 国内登录页。
pub const LOGIN_BASE_CN: &str = "https://login.dingtalk.com";
/// 国际版登录页。
pub const LOGIN_BASE_INTL: &str = "https://login.dingtalk.io";
/// TokenData.login_region 的国际版取值。
pub const REGION_INTL: &str = "international";

/// dws 的配置目录：`%DWS_CONFIG_DIR%`，否则 `%USERPROFILE%\.dws`（与 dws 共用登录态）。
pub fn default_config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("DWS_CONFIG_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    match home {
        Some(h) => h.join(".dws"),
        None => PathBuf::from(".dws"),
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim().trim_end_matches('/').to_string();
    (!s.is_empty()).then_some(s)
}

/// `<configDir>/mcp_url` 覆盖值（去空白、去结尾 `/`）。
pub fn mcp_url_override(config_dir: &Path) -> Option<String> {
    read_trimmed(&config_dir.join("mcp_url"))
}

/// MCP 基地址：`mcp_url` 文件 → 按登录区域取国内 / 国际默认值。
pub fn mcp_base(config_dir: &Path, intl: bool) -> String {
    if let Some(u) = mcp_url_override(config_dir) {
        return u;
    }
    if intl {
        MCP_BASE_INTL.into()
    } else {
        MCP_BASE_CN.into()
    }
}

pub fn login_base(intl: bool) -> &'static str {
    if intl {
        LOGIN_BASE_INTL
    } else {
        LOGIN_BASE_CN
    }
}

/// 编译期内置的 MCP 服务端点（`internal/syncdata/endpoints.go`）。
pub const ENDPOINTS: &[(&str, &str)] = &[
    ("agoal", "https://mcp-gw.dingtalk.com/server/1db49ea94ffe74c25a7079a68b4df6629c79130fb9095d1b499f507015d847a9"),
    ("aisearch", "https://mcp-gw.dingtalk.com/server/ai-search"),
    ("aitable", "https://mcp-gw.dingtalk.com/server/5f0d121611f14e878f7d42c3e32bf6c4a790d433066adae38c062a657c397047"),
    ("aitable-helper", "https://mcp-gw.dingtalk.com/server/bb2984ee6b10c1560b4fe943ca620f646bed31f215c551a53abf040b52591a95"),
    ("attendance", "https://mcp-gw.dingtalk.com/server/72c8e63fa17cae0ea5bf507e2594d56c7b286122a747a9a28d4c30ac430cc774"),
    ("attendance-wukong", "https://mcp-gw.dingtalk.com/server/6108af5ad4a429685416e98148a1d25b52ab88ffb680b12a7b3782c25b1a1150"),
    ("bot", "https://mcp-gw.dingtalk.com/server/4717d5cbb92ecdebd89c174e4331dc17207208a97622e2004cac49c0fbedc9d1"),
    ("calendar", "https://mcp-gw.dingtalk.com/server/3cb83d4ac411227c44c1abde4e4bfbae0ea2c172b83a78a33ffc3821d0d1be47"),
    ("chat", "https://mcp-gw.dingtalk.com/server/0a1609437385696b77fc4771c3ddaf5656b487f809966c0cc8d4755e7b1d3b74"),
    ("contact", "https://mcp-gw.dingtalk.com/server/db4b26cb38ea6a8739ad55d1997fa1da608cd36b33a6cf0f77884f70c49382fe"),
    // 补充服务（pkg/edition/default.go）：图片上传
    ("dingtalk-file", "https://mcp-gw.dingtalk.com/server/d48b09ddafc89bf921b777ff428f8fc88b14805ccdd9680e02b7be318e7ed4b4"),
    ("devapp", "https://mcp-gw.dingtalk.com/server/op-app"),
    ("mcpdev", "https://mcp-gw.dingtalk.com/server/62445d67b5b7971653fbd0f7c8092ee3b9ca59ce51a15ad0a1e0c0d7aac4ede5"),
    ("devdoc", "https://mcp-gw.dingtalk.com/server/47ec90fc0db1e68d84fdd2280129c219873b51e81a23adf9fe7fa29ee9b579b3"),
    ("ding", "https://mcp-gw.dingtalk.com/server/404106cbb828de22de78bd390e7af4b2b24ec0cdc5088440ce10a41614fa328d"),
    ("doc", "https://mcp-gw.dingtalk.com/server/91e17caf44f6ca1ed9c6ce614221a518ac93300ece63ca8d7e9b133f912e0607"),
    ("doc-comment", "https://mcp-gw.dingtalk.com/server/doc-comment"),
    ("drive", "https://mcp-gw.dingtalk.com/server/536f3b329ee774322b14361c666d6e9471e5bbb281b91ded8ca033b3ce7189af"),
    ("hrbrain", "https://mcp-gw.dingtalk.com/server/377efb1093f09206cea6ccd030880d274668fb2e7a4b1bb7b96996a4fe7bb619"),
    ("hrmregister", "https://mcp-gw.dingtalk.com/server/2494acfc37317871865c9c715664792200a52a89aeab58fee61cfc7262463c39"),
    ("im", "https://mcp-gw.dingtalk.com/server/450eede6b54d83e030140e66ec77c98a2e89a0869ef4db481f8217a98a42f821"),
    ("live", "https://mcp-gw.dingtalk.com/server/57fb66889659c56df8f0a1838026b9004d8f4257fbef54fd04a028426253a033"),
    ("mail", "https://mcp-gw.dingtalk.com/server/81395b96cfd92fd40858094064c1ed2f7f36eca3d7229d22aae426f74261a286"),
    ("minutes", "https://mcp-gw.dingtalk.com/server/1e798e16a79e82eb7933050fbd58ed3ba8934170efb7c92565e39a1fb1c888e1"),
    ("oa", "https://mcp-gw.dingtalk.com/server/8faff71bdfc3cb5437894ada5305b48214eb56408ca31e378f4be2773ba4500c"),
    ("pat", "https://mcp-gw.dingtalk.com/server/abc3c880fb90f04b52d1426aaf093766e5fc9ec38411688cbb74df42a584d374"),
    ("report", "https://mcp-gw.dingtalk.com/server/01d5a7b815babb03626bf3e505bad4c1e36ecf66876eaf6a7a466d9d5ccc9900"),
    ("sheet", "https://mcp-gw.dingtalk.com/server/f7340bef5170f3baf97815989fc2bff68f4c293be82b2106c5d3e9cbbb14a17f"),
    ("todo", "https://mcp-gw.dingtalk.com/server/0f51140eddcd913106c5821a4d0cd577b2d1a0b6cb452dd0e51ab41facf3a83c"),
    ("whiteboard", "https://mcp-gw.dingtalk.com/server/whiteboard"),
    ("wiki", "https://mcp-gw.dingtalk.com/server/wiki"),
];

const GATEWAY_HOSTS: &[&str] = &[
    "mcp-gw.dingtalk.com",
    "pre-mcp-gw.dingtalk.com",
    "mcp-gw.dingtalk.io",
    "pre-mcp-gw.dingtalk.io",
];

/// 产品 → MCP 端点。
///
/// 顺序：环境变量 `DINGTALK_<PRODUCT>_MCP_URL`（原样使用）→ 内置表。
/// 内置表的网关地址会按 `mcp_url` 覆盖值（`mcp.` → `mcp-gw.`）和登录区域（`.com` ↔ `.io`）改写主机。
pub fn endpoint(product: &str, config_dir: &Path, intl: bool) -> Option<String> {
    let env_key = format!(
        "DINGTALK_{}_MCP_URL",
        product.to_ascii_uppercase().replace('-', "_")
    );
    if let Ok(v) = std::env::var(&env_key) {
        let v = v.trim();
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    let raw = ENDPOINTS
        .iter()
        .find(|(p, _)| *p == product)
        .map(|(_, e)| *e)?;
    Some(rewrite_gateway(
        raw,
        mcp_url_override(config_dir).as_deref(),
        intl,
    ))
}

fn rewrite_gateway(raw: &str, base_override: Option<&str>, intl: bool) -> String {
    let Ok(mut u) = url::Url::parse(raw) else {
        return raw.to_string();
    };
    let host = u.host_str().unwrap_or_default().to_string();
    if !GATEWAY_HOSTS.contains(&host.as_str()) {
        return raw.to_string();
    }
    if let Some(base) = base_override {
        if let Ok(b) = url::Url::parse(base) {
            if let Some(bh) = b.host_str() {
                let gw = if let Some(rest) = bh.strip_prefix("pre-mcp.") {
                    format!("pre-mcp-gw.{rest}")
                } else if let Some(rest) = bh.strip_prefix("mcp.") {
                    format!("mcp-gw.{rest}")
                } else {
                    bh.to_string()
                };
                let _ = u.set_scheme(b.scheme());
                let _ = u.set_host(Some(&gw));
                let _ = u.set_port(b.port());
            }
        }
    }
    let host = u.host_str().unwrap_or_default().to_string();
    let swapped = if intl {
        host.strip_suffix(".dingtalk.com")
            .map(|h| format!("{h}.dingtalk.io"))
    } else {
        host.strip_suffix(".dingtalk.io")
            .map(|h| format!("{h}.dingtalk.com"))
    };
    if let Some(h) = swapped {
        let _ = u.set_host(Some(&h));
    }
    u.to_string().trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_rewrite() {
        let raw = "https://mcp-gw.dingtalk.com/server/abc";
        assert_eq!(rewrite_gateway(raw, None, false), raw);
        assert_eq!(
            rewrite_gateway(raw, None, true),
            "https://mcp-gw.dingtalk.io/server/abc"
        );
        assert_eq!(
            rewrite_gateway(raw, Some("https://pre-mcp.dingtalk.com"), false),
            "https://pre-mcp-gw.dingtalk.com/server/abc"
        );
        assert_eq!(
            rewrite_gateway("https://example.com/x", None, true),
            "https://example.com/x"
        );
    }
}
