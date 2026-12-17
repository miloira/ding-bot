//! 用自己的账号测试表情回应：只在“和自己的单聊”里操作。
//!
//!   cargo run --example react_test                      发 1 条标记消息给自己，再对它加 / 取消表情
//!   cargo run --example react_test -- <消息ID> [表情]   对已有消息操作（表情默认“赞”）
//!
//! 步骤：add_reaction → 读回消息确认 reaction → remove_reaction → 再读回确认已取消。

use std::time::Duration;

use dingtalk_bot::{BotEvent, BotOptions, DingTalkBot, MgetOptions, SendOptions, Target};
use serde_json::Value;

fn show(title: &str, r: &dingtalk_bot::ApiResult) {
    println!("\n== {title}: ok={} tool={:?}", r.ok, r.tool);
    if let Some(e) = &r.error {
        println!("   error: {e} code={:?}", r.error_code);
    }
    if let Some(a) = &r.arguments {
        println!("   arguments: {a}");
    }
    if let Some(d) = &r.data {
        println!("   data: {}", d.to_string().chars().take(1200).collect::<String>());
    }
}

/// 读回消息，返回 (会话 ID, reactions 投影)。
async fn read_back(bot: &DingTalkBot, mid: &str) -> (String, Value) {
    let r = bot
        .get_messages_by_ids_with(&[mid], MgetOptions { no_threads: true, ..Default::default() })
        .await;
    let m = r.data.as_ref().map(|d| d["messages"][0].clone()).unwrap_or(Value::Null);
    if !r.ok || m.is_null() {
        show("读回消息失败", &r);
    }
    (
        m["conversationId"].as_str().unwrap_or_default().to_string(),
        m.get("reactions").cloned().unwrap_or(Value::Null),
    )
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let bot = DingTalkBot::new(BotOptions { log_dir: Some("logs".into()), ..Default::default() });
    bot.on(|ev| {
        if let BotEvent::Error(e) = ev {
            eprintln!("[error] {e}");
        }
    });
    bot.start().await?;
    let me = bot.self_open_id().unwrap();
    let emoji = std::env::args().nth(2).unwrap_or_else(|| "赞".into());

    let mid = match std::env::args().nth(1) {
        Some(id) => id,
        None => {
            let marker = format!("dingtalk-bot 表情测试 {}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let r = bot
                .send_text(&Target::OpenDingTalkId(me), &marker, SendOptions { wait_delivery: true, ..Default::default() })
                .await;
            show("0. 发标记消息给自己", &r);
            r.data
                .as_ref()
                .and_then(|d| d["openMessageId"].as_str().map(str::to_string))
                .ok_or_else(|| anyhow::anyhow!("没拿到 openMessageId"))?
        }
    };
    let (cid, before) = read_back(&bot, &mid).await;
    anyhow::ensure!(!cid.is_empty(), "读不到消息 {mid} 的会话 ID");
    println!("消息 {mid}  会话 {cid}\n操作前 reactions: {before}");

    let r = bot.add_reaction(&cid, &mid, &emoji).await;
    show(&format!("1. add_reaction({emoji})"), &r);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (_, after_add) = read_back(&bot, &mid).await;
    println!("加表情后 reactions: {after_add}");

    let r = bot.remove_reaction(&cid, &mid, &emoji).await;
    show(&format!("2. remove_reaction({emoji})"), &r);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (_, after_remove) = read_back(&bot, &mid).await;
    println!("取消后 reactions: {after_remove}");

    let has = |v: &Value| v.to_string().contains(&emoji);
    println!(
        "\n结论：加表情{}，取消{}",
        if has(&after_add) { "已生效" } else { "读回里没看到（可能读回不含 reaction，去钉钉里确认）" },
        if !has(&after_remove) { "已生效" } else { "读回里仍有该表情" }
    );
    Ok(())
}
