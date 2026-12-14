//! 进程、哈希、时间等小工具。

use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

/// 处理链使用的装箱 Future。
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 结束进程及其子进程（命令规则超时用）。
pub fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let mut cmd;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd = std::process::Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        cmd = std::process::Command::new("kill");
        cmd.args(["-TERM", &pid.to_string()]);
    }
    let _ = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// 进程是否仍存活（单实例锁用）。
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// 解析 JSON，失败返回 None。
pub fn try_json(s: &str) -> Option<Value> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    serde_json::from_str(t).ok()
}

/// `{prefix}-{sha1(value) 前 24 位}`，用作幂等键。
pub fn hash_key(prefix: &str, value: &str) -> String {
    let hex = sha1_smol::Sha1::from(value).digest().to_string();
    format!("{prefix}-{}", &hex[..24])
}

/// sha1 十六进制。
pub fn sha1_hex(value: &str) -> String {
    sha1_smol::Sha1::from(value).digest().to_string()
}

/// 按字符（非字节）截断。
pub fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// ISO-8601 UTC 时间，毫秒精度，例如 `2026-12-14T02:54:52.426Z`。
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
