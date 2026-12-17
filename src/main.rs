//! dingtalk-bot 账号工具：登录、查看登录态、退出登录（登录态与 dws 共用）。
//!
//! 收发消息、自动回复等功能都在库里（`dingtalk_bot::DingTalkBot`），用法见 `examples/`。
//!
//! 用法：
//!   dingtalk-bot login  [--device] [--intl] [--no-browser] [--config-dir <目录>]
//!   dingtalk-bot status [--profile <corpId[:userId]>] [--config-dir <目录>]
//!   dingtalk-bot logout [--profile <corpId[:userId]>] [--config-dir <目录>]

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::json;

use dingtalk_bot::dingtalk::{auth, config as dtconfig, login};

enum Cmd {
    Login,
    Status,
    Logout,
}

struct Args {
    cmd: Cmd,
    device: bool,
    intl: bool,
    no_browser: bool,
    config_dir: Option<PathBuf>,
    profile: Option<String>,
}

const USAGE: &str = "用法:
  dingtalk-bot login  [--device] [--intl] [--no-browser] [--config-dir <目录>]
  dingtalk-bot status [--profile <corpId[:userId]>] [--config-dir <目录>]
  dingtalk-bot logout [--profile <corpId[:userId]>] [--config-dir <目录>]

  --device      用设备码登录（没有浏览器的环境）
  --intl        国际版钉钉
  --no-browser  不自动打开浏览器，只打印授权链接
  --profile     多组织时选择账号
  --config-dir  登录态目录，默认与 dws 共用（%USERPROFILE%\\.dws 或 %DWS_CONFIG_DIR%）";

fn parse_args() -> Result<Args> {
    let mut it = std::env::args().skip(1);
    let cmd = match it.next().as_deref() {
        Some("login") => Cmd::Login,
        Some("status") => Cmd::Status,
        Some("logout") => Cmd::Logout,
        Some("-h" | "--help") | None => {
            println!("{USAGE}");
            std::process::exit(0);
        }
        Some(other) => bail!("未知命令 {other}\n{USAGE}"),
    };
    let mut a = Args { cmd, device: false, intl: false, no_browser: false, config_dir: None, profile: None };
    while let Some(x) = it.next() {
        match x.as_str() {
            "--device" => a.device = true,
            "--intl" | "--international" => a.intl = true,
            "--no-browser" => a.no_browser = true,
            "--profile" => a.profile = Some(it.next().context("--profile 缺少值")?),
            "--config-dir" => a.config_dir = Some(it.next().context("--config-dir 缺少路径")?.into()),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("未知参数 {other}\n{USAGE}"),
        }
    }
    Ok(a)
}

#[tokio::main]
async fn main() {
    if let Err(e) = real_main().await {
        eprintln!("[fatal] {e:#}");
        std::process::exit(1);
    }
}

async fn real_main() -> Result<()> {
    let args = parse_args()?;
    let dir = args.config_dir.clone().unwrap_or_else(dtconfig::default_config_dir);
    match args.cmd {
        Cmd::Login => cmd_login(&dir, &args).await,
        Cmd::Status => cmd_status(&dir, args.profile.clone()).await,
        Cmd::Logout => cmd_logout(&dir, args.profile.clone()).await,
    }
}

async fn cmd_login(cfg: &Path, args: &Args) -> Result<()> {
    let o = login::LoginOptions { intl: args.intl, no_browser: args.no_browser, corp_id: None };
    let t = if args.device {
        login::login_device(cfg, &o, |step| match step {
            login::DeviceStep::Prompt { url, user_code } => {
                println!("在浏览器或钉钉里打开下面的链接并确认登录（验证码 {user_code}）：\n{url}");
            }
        })
        .await?
    } else {
        login::login_browser(cfg, &o, |url| {
            println!("正在打开浏览器授权；如果没有自动打开，请手动访问：\n{url}");
        })
        .await?
    };
    println!("登录成功：{} / {}（{}）", t.corp_name, t.user_name, t.user_id);
    println!("登录态已保存到 {}（与 dws 共用）", cfg.display());
    Ok(())
}

async fn cmd_status(cfg: &Path, profile: Option<String>) -> Result<()> {
    let session = auth::Session::new(cfg.to_path_buf(), profile);
    let loaded = match session.load().await {
        Ok(l) => l,
        Err(e) => {
            println!("{}", serde_json::to_string_pretty(&json!({ "authenticated": false, "message": e.to_string() }))?);
            return Ok(());
        }
    };
    let (authenticated, refreshed, message) = if loaded.token.access_valid() {
        (true, false, None)
    } else if loaded.token.refresh_valid() {
        match session.token().await {
            Ok(_) => (true, true, None),
            Err(e) => (false, false, Some(e.to_string())),
        }
    } else {
        (false, false, Some("登录已过期，请重新执行 dingtalk-bot login".to_string()))
    };
    let t = session.load().await.map(|l| l.token).unwrap_or(loaded.token);
    let out = json!({
        "authenticated": authenticated,
        "refreshed": refreshed,
        "message": message,
        "token_valid": t.access_valid(),
        "refresh_token_valid": t.refresh_valid(),
        "expires_at": t.expires_at,
        "refresh_expires_at": t.refresh_expires_at,
        "corp_id": t.corp_id,
        "corp_name": t.corp_name,
        "user_id": t.user_id,
        "user_name": t.user_name,
        "config_dir": cfg.display().to_string(),
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

async fn cmd_logout(cfg: &Path, profile: Option<String>) -> Result<()> {
    let cfg2 = cfg.to_path_buf();
    let r = tokio::task::spawn_blocking(move || auth::logout(&cfg2, profile.as_deref())).await??;
    match r {
        Some(sel) => println!("已删除登录态 {sel}"),
        None => println!("当前没有登录态"),
    }
    Ok(())
}
