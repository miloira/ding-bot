//! 用自己的账号验证新移植的接口：只调用只读接口，外加一次短暂的事件订阅（建好后立即取消），
//! 不发消息、不改任何群或会话设置。
//!
//!   cargo run --example port_check

use std::time::Duration;

use dingtalk_bot::{
    ApiResult, BotEvent, BotOptions, ChatListMineOptions, ChatSearchOptions, ConsumeSpec,
    DingTalkBot, GetMessagesOptions, Target,
};

fn show(name: &str, r: &ApiResult) {
    let data = r.data.as_ref().map(|d| d.to_string()).unwrap_or_default();
    println!(
        "{} {name}  tool={:?}\n   {}{}",
        if r.ok { "OK  " } else { "FAIL" },
        r.tool,
        r.error.as_deref().map(|e| format!("error: {e}  ")).unwrap_or_default(),
        data.chars().take(300).collect::<String>()
    );
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let bot = DingTalkBot::new(BotOptions::default());
    bot.on(|ev| match ev {
        BotEvent::Listener(s) => println!("[listener] {} {} {}", s.kind, s.state, s.line.clone().unwrap_or_default()),
        BotEvent::Consumed(e) => println!("[consumed] {} {}", e.event_type, e.record),
        BotEvent::Error(e) => eprintln!("[error] {e}"),
        _ => {}
    });
    bot.start().await?;
    let me = Target::OpenDingTalkId(bot.self_open_id().unwrap());

    // 拿一条自聊消息和一个群做参数
    let h = bot.get_messages(&me, GetMessagesOptions { limit: Some(5), no_reactions: true, ..Default::default() }).await;
    let msg = h.data.as_ref().and_then(|d| d["messages"].as_array().and_then(|a| a.first().cloned()));
    let mid = msg.as_ref().and_then(|m| m["messageId"].as_str().map(str::to_string));
    let self_cid = msg.as_ref().and_then(|m| m["conversationId"].as_str().map(str::to_string));
    println!("自聊消息 {mid:?} 会话 {self_cid:?}");

    let s = bot.chat_search(ChatSearchOptions { query: "群".into(), limit: Some(5), ..Default::default() }).await;
    show("chat_search", &s);
    let cid = s.data.as_ref().and_then(|d| d["chats"][0]["openConversationId"].as_str().map(str::to_string));

    show("chat_list_mine", &bot.chat_list_mine(ChatListMineOptions { limit: Some(5), ..Default::default() }).await);
    show("category_list", &bot.category_list().await);
    show("chat_join_requests", &bot.chat_join_requests(Some(5), None).await);
    show("bot_search_mine", &bot.bot_search_mine(None, 1, Some(5)).await);
    show("bot_find", &bot.bot_find("助手", Some(3), None).await);
    show("event_schema(todo)", &bot.event_schema("user_todo_task_create", None).await);
    if let Some(m) = &mid {
        show("read_status", &bot.read_status(m, None, Vec::<String>::new()).await);
    }
    if let Some(c) = &self_cid {
        show("list_pins(自聊)", &bot.list_pins(c, None, Some(5)).await);
    }
    if let Some(c) = &cid {
        show("chat_bots", &bot.chat_bots(c).await);
        show("chat_roles", &bot.chat_roles(c).await);
        show("list_pins(群)", &bot.list_pins(c, None, Some(5)).await);
    }

    // 订阅待办 + 日程事件 5 秒，验证 consume 能建订阅，然后取消
    let mut spec = ConsumeSpec::new(["user_todo_task_create", "user_calendar_event_changed"]);
    spec.label = Some("consume-check".into());
    let h = bot.consume(spec);
    tokio::time::sleep(Duration::from_secs(5)).await;
    println!("consume 订阅 ID: {:?}", h.subscribe_ids());
    h.stop().await;
    bot.stop().await;
    Ok(())
}
