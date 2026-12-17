//! # ding-bot
//!
//! 把自己的钉钉号变成自动回复机器人。消息以你本人身份发出。
//!
//! 登录、MCP 工具调用、个人事件订阅与 Stream 长连接、文件上传下载全部是钉钉 Workspace CLI（dws）
//! 源码的原生 Rust 移植（见 [`dingtalk`]），运行时不需要 dws.exe 或 Node.js；登录态与 dws 共用。
//!
//! ```no_run
//! use ding_bot::{guards, BotOptions, DingBot, ListenSpec};
//! use regex::Regex;
//!
//! # async fn demo() -> anyhow::Result<()> {
//! let bot = DingBot::new(BotOptions { dry_run: true, ..Default::default() });
//! bot.middleware(guards::direct_only());
//! bot.middleware(guards::rate_limit(guards::RateLimit { cooldown_seconds: 30, max_per_hour: 40 }));
//! bot.hear(Regex::new(r"^查(.+)").unwrap(), |msg| async move {
//!     msg.reply(&format!("查 {}", msg.cap(1))).await;
//! });
//! bot.fallback(|msg| async move { msg.reply("稍后回复").await; });
//! bot.start().await?;
//! bot.listen(ListenSpec::new("all-direct"));
//! # Ok(()) }
//! ```

pub mod api;
pub mod bot;
pub mod dingtalk;
pub mod event_ext;
pub mod guards;
pub mod history;
pub mod im_ext;
pub mod message;
pub mod products;
pub mod send;
pub mod util;

pub use api::{
    ChatCreateOptions, ChatListOptions, ChatMembersOptions, EventListOptions, EventStatusOptions,
    MyGroupsOptions, TopConversationsOptions, UnreadChatsOptions,
};
pub use bot::{
    ApiResult, BotContent, BotEvent, BotOptions, BotTarget, DingBot, ListenSpec,
    ListenerHandle, ListenerStatus, Next, Pattern, RunResult, SendOptions, Target, UserInfo,
    WebhookContent, WebhookOptions, WriteMeta,
};
pub use dingtalk::{DingTalk, DtError, ErrorKind, ToolCaller};
pub use history::{
    AtMeOptions, DownloadTo, FlagListOptions, GetMessagesOptions, MgetOptions,
    RecentConversationsOptions, SearchMessagesOptions, ThreadRepliesOptions,
};
pub use bot::ConsumedEvent;
pub use dingtalk::event::RuleOptions;
pub use event_ext::{AppEventSend, ConsumeSpec};
pub use im_ext::{ChatListMineOptions, ChatSearchOptions, EditMessageOptions, JoinAudit, TextEmotion};
pub use message::{Message, MessageType};
pub use send::{DownloadResourceOptions, StreamCardOptions};
pub use util::{kill_tree, BoxFuture};
#[allow(deprecated)]
pub use bot::DingTalkBot;
