//! 钉钉“自己的号变机器人”：读取 config.json，按规则以本人身份自动回复。
//!
//! 用法：
//!   ding-bot login [--device] [--intl] [--no-browser]   登录（与 dws 共用登录态）
//!   ding-bot status                                    查看登录态
//!   ding-bot logout                                    删除当前登录态
//!   ding-bot [run] [--dry-run] [--test-self] [--config <config.json>]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use ding_bot::dingtalk::{auth, config as dtconfig, login};
use ding_bot::guards::{self, RateLimit};
use ding_bot::util::{kill_tree, truncate_chars};
use ding_bot::{BotEvent, BotOptions, DingTalkBot, ListenSpec, Message};

/* ---------------- 配置 ---------------- */

#[derive(Debug, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    /// 可选：登录态目录，默认与 dws 共用 %USERPROFILE%\.dws
    config_dir: Option<String>,
    /// 可选：profile（多组织时用），同 dws --profile
    profile: Option<String>,
    listen: ListenCfg,
    reply: ReplyCfg,
    guard: GuardCfg,
    test: TestCfg,
    rules: Vec<RuleCfg>,
    default_reply: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ListenCfg {
    kinds: Vec<String>,
    events: Vec<String>,
    /// 是否处理自己发出的消息（默认 false）。开启后自己发的消息也会走规则并可能触发回复。
    include_self: bool,
}

impl Default for ListenCfg {
    fn default() -> Self {
        ListenCfg {
            kinds: vec!["all-direct".into()],
            events: vec!["message".into()],
            include_self: false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ReplyCfg {
    #[serde(rename = "as")]
    as_: String,
    ai_tag: bool,
    max_length: usize,
}

impl Default for ReplyCfg {
    fn default() -> Self {
        ReplyCfg {
            as_: "user".into(),
            ai_tag: false,
            max_length: 800,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GuardCfg {
    reply_to_all: bool,
    log_content: bool,
    quiet_hours: Vec<String>,
    cooldown_seconds: u64,
    max_replies_per_hour: u32,
    allow_senders: Vec<String>,
    block_senders: Vec<String>,
    block_name_keywords: Vec<String>,
    allow_groups: Vec<String>,
    max_restarts: u32,
}

impl Default for GuardCfg {
    fn default() -> Self {
        GuardCfg {
            reply_to_all: false,
            log_content: true,
            quiet_hours: vec![],
            cooldown_seconds: 30,
            max_replies_per_hour: 40,
            allow_senders: vec![],
            block_senders: vec![],
            block_name_keywords: vec![],
            allow_groups: vec![],
            max_restarts: 5,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct TestCfg {
    self_chat_ids: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RuleCfg {
    /// 字符串或字符串数组；"/正则/flags" 为正则，否则为包含匹配
    #[serde(rename = "match")]
    match_: Value,
    reply: Option<String>,
    command: Option<String>,
    timeout_seconds: Option<u64>,
}

enum Matcher {
    Contains(String),
    Regex(Regex),
}

struct Rule {
    matchers: Vec<Matcher>,
    reply: Option<String>,
    command: Option<String>,
    timeout: Duration,
}

impl Rule {
    fn matches(&self, text: &str) -> bool {
        self.matchers.iter().any(|m| match m {
            Matcher::Contains(s) => text.contains(s.as_str()),
            Matcher::Regex(r) => r.is_match(text),
        })
    }
}

/// "/pat/flags" → 正则（flags 为空时默认 i，支持 i m s；g/u/y 忽略）。
fn compile_matcher(p: &str) -> Option<Matcher> {
    if p.is_empty() {
        return None;
    }
    if let Some(rest) = p.strip_prefix('/') {
        if let Some(idx) = rest.rfind('/') {
            let (pat, flags) = (&rest[..idx], &rest[idx + 1..]);
            if flags.chars().all(|c| c.is_ascii_lowercase()) {
                let flags = if flags.is_empty() { "i" } else { flags };
                let inline: String = flags
                    .chars()
                    .filter(|c| matches!(c, 'i' | 'm' | 's'))
                    .collect();
                let src = if inline.is_empty() {
                    pat.to_string()
                } else {
                    format!("(?{inline}){pat}")
                };
                return match Regex::new(&src) {
                    Ok(r) => Some(Matcher::Regex(r)),
                    Err(e) => {
                        eprintln!("[warn] 规则正则无效，已忽略 {p}: {e}");
                        None
                    }
                };
            }
        }
    }
    Some(Matcher::Contains(p.to_string()))
}

fn compile_rules(cfg: &[RuleCfg]) -> Vec<Rule> {
    cfg.iter()
        .map(|r| {
            let pats: Vec<String> = match &r.match_ {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                _ => vec![],
            };
            Rule {
                matchers: pats.iter().filter_map(|p| compile_matcher(p)).collect(),
                reply: r.reply.clone(),
                command: r.command.clone(),
                timeout: Duration::from_secs(r.timeout_seconds.unwrap_or(30).max(1)),
            }
        })
        .collect()
}

fn now_local() -> String {
    chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()
}

fn render(tpl: &str, sender: &str, content: &str, time: &str) -> String {
    tpl.replace("${sender}", sender)
        .replace("${content}", content)
        .replace("${time}", time)
}

/* ---------------- 命令规则 ---------------- */

/// 执行规则命令，stdout 作为回复。
///
/// 安全：消息内容不会拼进命令行（防命令注入），而是通过 stdin 和环境变量
/// BOT_CONTENT / BOT_SENDER / BOT_SENDER_ID / BOT_CONVERSATION_ID / BOT_TIME 传给命令。
async fn exec_command(
    rule: &Rule,
    command: &str,
    msg: &Message,
    time: &str,
) -> Result<String, String> {
    let mut cmd;
    #[cfg(windows)]
    {
        cmd = tokio::process::Command::new("cmd");
        cmd.arg("/D")
            .arg("/S")
            .arg("/C")
            .raw_arg(format!("\"{command}\""));
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(command);
    }
    cmd.env("BOT_CONTENT", &msg.text)
        .env("BOT_SENDER", &msg.sender)
        .env("BOT_SENDER_ID", msg.sender_id.clone().unwrap_or_default())
        .env(
            "BOT_CONVERSATION_ID",
            msg.conversation_id.clone().unwrap_or_default(),
        )
        .env("BOT_TIME", time)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        let input = msg.text.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(input.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }
    match tokio::time::timeout(rule.timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() {
                Ok(stdout)
            } else {
                Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
            }
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            Err("command timeout".into())
        }
    }
}

/// 处理链第一关：自己的消息、发送人白名单。返回 Some(原因) 表示跳过。
///
/// - 自己的消息（程序自己发出的回复已由库按指纹跳过）：`--test-self` 只放行 `test.selfChatIds`；否则 `listen.includeSelf=true` 才放行。
///   放行的自己的消息不受发送人白名单限制（群白名单、静默时段、限流照常生效）。
/// - 别人的消息：`replyToAll=false` 且白名单为空 → 谁都不回；白名单非空 → 只回名单内的人。
fn self_or_whitelist_skip(
    msg: &Message,
    guard: &GuardCfg,
    test: &TestCfg,
    test_self: bool,
    include_self: bool,
) -> Option<&'static str> {
    if msg.is_self {
        let cid = msg.conversation_id.clone().unwrap_or_default();
        let allowed = if test_self {
            test.self_chat_ids.contains(&cid)
        } else {
            include_self
        };
        return (!allowed).then_some("self-message");
    }
    if !guard.allow_senders.is_empty() {
        let ok = msg
            .sender_id
            .as_ref()
            .is_some_and(|s| guard.allow_senders.contains(s));
        return (!ok).then_some("sender-not-allowed");
    }
    if !guard.reply_to_all {
        // 空白名单 = 谁都不回，要回所有人必须显式 replyToAll=true
        return Some("no-whitelist");
    }
    None
}

/* ---------------- 参数 ---------------- */

enum Cmd {
    Run,
    Login { device: bool },
    Status,
    Logout,
}

struct Args {
    cmd: Cmd,
    dry_run: bool,
    test_self: bool,
    intl: bool,
    no_browser: bool,
    config: PathBuf,
    profile: Option<String>,
}

const USAGE: &str = "用法:
  ding-bot login [--device] [--intl] [--no-browser] [--config <config.json>]
  ding-bot status [--profile <corpId[:userId]>] [--config <config.json>]
  ding-bot logout [--profile <corpId[:userId]>] [--config <config.json>]
  ding-bot [run] [--dry-run] [--test-self] [--config <config.json>]";

fn parse_args() -> Result<Args> {
    let mut a = Args {
        cmd: Cmd::Run,
        dry_run: false,
        test_self: false,
        intl: false,
        no_browser: false,
        config: PathBuf::from("config.json"),
        profile: None,
    };
    let mut it = std::env::args().skip(1).peekable();
    if let Some(first) = it.peek() {
        let c = match first.as_str() {
            "run" => Some(Cmd::Run),
            "login" => Some(Cmd::Login { device: false }),
            "status" => Some(Cmd::Status),
            "logout" => Some(Cmd::Logout),
            _ => None,
        };
        if let Some(c) = c {
            a.cmd = c;
            it.next();
        }
    }
    while let Some(x) = it.next() {
        match x.as_str() {
            "--dry-run" => a.dry_run = true,
            "--test-self" => a.test_self = true,
            "--device" => a.cmd = Cmd::Login { device: true },
            "--intl" | "--international" => a.intl = true,
            "--no-browser" => a.no_browser = true,
            "--profile" => a.profile = Some(it.next().context("--profile 缺少值")?),
            "--config" | "-c" => a.config = it.next().context("--config 缺少路径")?.into(),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("未知参数 {other}\n{USAGE}"),
        }
    }
    Ok(a)
}

fn load_config(path: &Path, required: bool) -> Result<Config> {
    let s = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) if !required => return Ok(Config::default()),
        Err(_) => bail!("找不到配置文件 {}", path.display()),
    };
    let s = s.trim_start_matches('\u{feff}');
    serde_json::from_str(s).with_context(|| format!("{} 解析失败", path.display()))
}

fn print_log(r: &Value) {
    let g = |k: &str| match r.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    };
    match g("dir").as_str() {
        "in" => println!("[in] {}: {}", g("sender"), truncate_chars(&g("text"), 60)),
        "out" => println!(
            "[reply{}] -> {}: {}",
            if r.get("dryRun").is_some() {
                ":dry"
            } else {
                ""
            },
            g("to"),
            g("reply")
        ),
        "skip" => println!("[skip] {} {}", g("reason"), g("sender")),
        "fail" => eprintln!("[fail] {} {}", g("action"), g("error")),
        _ => {}
    }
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
    let required = matches!(args.cmd, Cmd::Run);
    let config = load_config(&args.config, required)?;
    let config_dir = config
        .config_dir
        .clone()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(dtconfig::default_config_dir);
    let profile = args.profile.clone().or(config.profile.clone());
    match args.cmd {
        Cmd::Login { device } => cmd_login(&config_dir, device, &args).await,
        Cmd::Status => cmd_status(&config_dir, profile).await,
        Cmd::Logout => cmd_logout(&config_dir, profile).await,
        Cmd::Run => run_bot(args, config, config_dir, profile).await,
    }
}

async fn cmd_login(cfg: &Path, device: bool, args: &Args) -> Result<()> {
    let o = login::LoginOptions {
        intl: args.intl,
        no_browser: args.no_browser,
        corp_id: None,
    };
    let t = if device {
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
    println!(
        "登录成功：{} / {}（{}）",
        t.corp_name, t.user_name, t.user_id
    );
    println!("登录态已保存到 {}（与 dws 共用）", cfg.display());
    Ok(())
}

async fn cmd_status(cfg: &Path, profile: Option<String>) -> Result<()> {
    let session = auth::Session::new(cfg.to_path_buf(), profile.clone());
    let loaded = match session.load().await {
        Ok(l) => l,
        Err(e) => {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &json!({ "authenticated": false, "message": e.to_string() })
                )?
            );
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
        (
            false,
            false,
            Some("登录已过期，请重新执行 ding-bot login".to_string()),
        )
    };
    let t = session
        .load()
        .await
        .map(|l| l.token)
        .unwrap_or(loaded.token);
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

async fn run_bot(
    args: Args,
    config: Config,
    config_dir: PathBuf,
    profile: Option<String>,
) -> Result<()> {
    let root = std::path::absolute(&args.config)?
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    if config.reply.as_ != "user" {
        bail!("reply.as 只支持 \"user\"（本人身份）；企业机器人请用库里的 send_as_bot");
    }

    let guard = Arc::new(config.guard);
    let test = Arc::new(config.test);
    let rules = Arc::new(compile_rules(&config.rules));
    let default_reply = config.default_reply.filter(|s| !s.is_empty());
    let max_length = config.reply.max_length;
    let test_self = args.test_self;
    let include_self = config.listen.include_self;

    let bot = DingTalkBot::new(BotOptions {
        config_dir: Some(config_dir.clone()),
        profile,
        dry_run: args.dry_run,
        ai_tag: config.reply.ai_tag,
        log_dir: Some(root.join("logs")),
        log_content: guard.log_content,
        lock_file: Some(root.join(".bot.lock")),
        subscription_state_file: Some(root.join(".bot.subscriptions.json")),
        // 自测模式下自己发的消息要进处理链，由下面的中间件按 selfChatIds 放行
        handle_self: test_self || include_self,
        max_restarts: guard.max_restarts,
        cwd: root.clone(),
        ..Default::default()
    });

    bot.on(|ev| match ev {
        BotEvent::Log(r) => print_log(r),
        BotEvent::Listener(s) => {
            let ids = if s.subscribe_ids.is_empty() {
                String::new()
            } else {
                format!(" subscribe_ids={}", s.subscribe_ids.join(","))
            };
            println!(
                "[{}] {}{} {}",
                s.kind,
                s.state,
                ids,
                s.line.clone().unwrap_or_default()
            );
        }
        BotEvent::Error(e) => eprintln!("[error] {e}"),
        _ => {}
    });

    // 1. 自己的消息 + 发送人白名单（fail-closed）
    {
        let (guard, test) = (guard.clone(), test.clone());
        bot.middleware(move |msg, next| {
            let (guard, test) = (guard.clone(), test.clone());
            async move {
                if let Some(reason) =
                    self_or_whitelist_skip(&msg, &guard, &test, test_self, include_self)
                {
                    return msg.skip(reason);
                }
                next.run().await;
            }
        });
    }
    // 2. 群聊白名单；3. 黑名单；4. 昵称关键词；5. 静默时段；6. 限流（自己的消息不受 2 之外的发送人类规则影响）
    bot.middleware(guards::allow_groups(&guard.allow_groups));
    bot.middleware(guards::block_senders(&guard.block_senders));
    {
        let words = guard.block_name_keywords.clone();
        bot.middleware(move |msg, next| {
            let blocked = !msg.is_self
                && words
                    .iter()
                    .any(|w| !w.is_empty() && msg.sender.contains(w.as_str()));
            async move {
                if blocked {
                    return msg.skip("sender-name-blocked");
                }
                next.run().await;
            }
        });
    }
    bot.middleware(guards::quiet_hours(&guard.quiet_hours));
    bot.middleware(guards::rate_limit(RateLimit {
        cooldown_seconds: guard.cooldown_seconds,
        max_per_hour: guard.max_replies_per_hour,
    }));

    // 规则匹配 → 回复
    {
        let rules = rules.clone();
        bot.fallback(move |msg| {
            let (rules, default_reply) = (rules.clone(), default_reply.clone());
            async move {
                let bot = msg.bot().clone();
                let time = now_local();
                let rule = rules.iter().find(|r| r.matches(&msg.text));
                let reply = match rule {
                    Some(r) if r.command.is_some() => {
                        match exec_command(r, r.command.as_deref().unwrap(), &msg, &time).await {
                            Ok(out) if !out.is_empty() => out,
                            Ok(_) => return bot.log_skip(&msg, "empty-reply"),
                            Err(e) => {
                                let reason: String =
                                    format!("command-failed:{e}").chars().take(200).collect();
                                return bot.log_skip(&msg, &reason);
                            }
                        }
                    }
                    Some(r) => render(
                        r.reply.as_deref().unwrap_or(""),
                        &msg.sender,
                        &msg.text,
                        &time,
                    ),
                    None => match &default_reply {
                        Some(d) => render(d, &msg.sender, &msg.text, &time),
                        None => return bot.log_skip(&msg, "no-rule"),
                    },
                };
                if reply.is_empty() {
                    return bot.log_skip(&msg, "empty-reply");
                }
                let reply = truncate_chars(&reply, max_length);
                msg.reply(&reply).await;
            }
        });
    }

    println!("=== 钉钉本号自动回复 (ding-bot，原生实现) ===");
    println!("登录态目录: {}", config_dir.display());
    println!(
        "模式: {} | 身份: user | AI角标: {}",
        if args.dry_run {
            "DRY-RUN（只记日志不发送）"
        } else {
            "真实发送"
        },
        if config.reply.ai_tag { "开" } else { "关" }
    );

    bot.start().await?;
    let user = bot.user().unwrap();
    println!(
        "账号: {} {} ({})",
        user.corp_name.unwrap_or_default(),
        user.name.unwrap_or_default(),
        user.user_id.unwrap_or_default()
    );
    let Some(self_id) = bot.self_open_id() else {
        bot.stop().await;
        bail!(
            "无法探测本人 openDingTalkId，无法过滤“自己发出的消息”。为防误回自己的消息，拒绝启动。"
        );
    };
    println!("本人 openDingTalkId: {self_id}");
    if test_self {
        let ids = if test.self_chat_ids.is_empty() {
            "空".to_string()
        } else {
            test.self_chat_ids.join(", ")
        };
        println!("模式: 自测（只处理 selfChatIds 里的自聊会话: {ids}）");
    } else if include_self {
        println!("自发消息: 处理（listen.includeSelf=true；不会回复程序自己发出的回复）");
    } else {
        println!("自发消息过滤: 开（不处理你发出的任何消息）");
    }
    if !guard.reply_to_all && guard.allow_senders.is_empty() {
        println!("回复范围: 白名单为空且 replyToAll=false → 只记录，不回复任何人（除自测会话）");
    } else if guard.reply_to_all {
        println!("回复范围: 所有人");
    } else {
        println!("回复范围: 白名单 {} 人", guard.allow_senders.len());
    }

    let kinds = if config.listen.kinds.is_empty() {
        vec!["all-direct".to_string()]
    } else {
        config.listen.kinds
    };
    for kind in &kinds {
        let mut spec = ListenSpec::new(kind);
        spec.events = config.listen.events.clone();
        bot.listen(spec);
    }

    tokio::signal::ctrl_c().await?;
    println!("\n[shutdown] 取消订阅、关闭长连接…");
    bot.stop().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchers() {
        let r = compile_rules(&[RuleCfg {
            match_: json!(["/^HELLO/", "报价"]),
            ..Default::default()
        }]);
        assert!(r[0].matches("hello world")); // 无 flags 时默认 i
        assert!(r[0].matches("要个报价"));
        assert!(!r[0].matches("say hello"));
        let r = compile_rules(&[RuleCfg {
            match_: json!("/^a$/m"),
            ..Default::default()
        }]);
        assert!(r[0].matches("x\na")); // 显式 flags 时不自动加 i
        assert!(!r[0].matches("x\nA"));
        let r = compile_rules(&[RuleCfg {
            match_: json!("/a/b/"),
            ..Default::default()
        }]);
        assert!(r[0].matches("xa/by"));
    }

    #[test]
    fn render_template() {
        assert_eq!(
            render("${sender}说${content}@${time}", "张三", "你好", "T"),
            "张三说你好@T"
        );
    }

    #[test]
    fn config_defaults() {
        let c: Config =
            serde_json::from_str(r#"{"guard":{"replyToAll":true},"dwsPath":"ignored"}"#).unwrap();
        assert!(c.guard.reply_to_all);
        assert_eq!(c.guard.cooldown_seconds, 30);
        assert_eq!(c.reply.max_length, 800);
        assert_eq!(c.listen.kinds, ["all-direct"]);
    }

    #[test]
    fn include_self_config_and_gate() {
        let c: Config = serde_json::from_str(r#"{"listen":{"includeSelf":true}}"#).unwrap();
        assert!(c.listen.include_self);
        assert_eq!(c.listen.kinds, ["all-direct"]);
        assert!(!Config::default().listen.include_self);

        let bot = DingTalkBot::new(BotOptions::default());
        bot.set_self_open_id(Some("Dme".into()));
        let mine = Message::new(
            &bot,
            json!({ "sender_open_dingtalk_id": "Dme", "conversation_id": "cid1", "content": "查天气" }),
            "all-direct",
        );
        let other = Message::new(
            &bot,
            json!({ "sender_open_dingtalk_id": "Dx", "content": "hi" }),
            "all-direct",
        );
        let g = GuardCfg::default();
        let t = TestCfg::default();
        assert_eq!(
            self_or_whitelist_skip(&mine, &g, &t, false, false),
            Some("self-message")
        );
        // 开启后：自己的消息放行，且不受空白名单 fail-closed 影响；别人的仍按白名单
        assert_eq!(self_or_whitelist_skip(&mine, &g, &t, false, true), None);
        assert_eq!(
            self_or_whitelist_skip(&other, &g, &t, false, true),
            Some("no-whitelist")
        );
        let wl = GuardCfg {
            allow_senders: vec!["Dx".into()],
            ..Default::default()
        };
        assert_eq!(self_or_whitelist_skip(&mine, &wl, &t, false, true), None);
        assert_eq!(self_or_whitelist_skip(&other, &wl, &t, false, false), None);
        // --test-self 仍只放行 selfChatIds
        assert_eq!(
            self_or_whitelist_skip(&mine, &g, &t, true, true),
            Some("self-message")
        );
        let t2 = TestCfg {
            self_chat_ids: vec!["cid1".into()],
        };
        assert_eq!(self_or_whitelist_skip(&mine, &g, &t2, true, false), None);
    }

    #[tokio::test]
    async fn command_gets_content_via_stdin_without_shell_injection() {
        let bot = DingTalkBot::new(BotOptions::default());
        let msg = Message::new(
            &bot,
            json!({ "content": "hi & echo pwned", "sender": "a" }),
            "all-direct",
        );
        let rule = Rule {
            matchers: vec![],
            reply: None,
            command: None,
            timeout: Duration::from_secs(10),
        };
        let cmd = if cfg!(windows) { "more" } else { "cat" };
        let out = exec_command(&rule, cmd, &msg, "t").await.unwrap();
        assert_eq!(out, "hi & echo pwned");
    }
}
