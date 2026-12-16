# ding-bot

把自己的钉钉号变成自动回复机器人（Rust）。**消息以你本人身份发出**，对方看到的是你，不是机器人。

和 [dws-bot](../dws-bot) 的区别：dws-bot 通过子进程调用 `dws.exe`；ding-bot 把钉钉官方 Workspace CLI（[dingtalk-workspace-cli](https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli)）里用到的那部分 Go 代码**直接移植成了 Rust**，运行时不需要 dws.exe，也不需要 Node.js。

| 能力 | 移植自 dws 源码 | ding-bot 模块 |
|---|---|---|
| 登录（浏览器授权 / 设备码） | `internal/auth/oauth_provider.go`、`device_flow.go` | `dingtalk::login` |
| 登录态读写、自动刷新 | `internal/auth/token.go`、`profiles.go`、`filelock.go`、`internal/keychain/keychain_windows.go` | `dingtalk::auth`、`dingtalk::keychain` |
| MCP 工具调用 | `internal/transport/client.go`、`internal/app/runner.go` | `dingtalk::mcp` |
| 以本人身份收消息 | `event +listen-im`：`internal/event/personal`、`internal/event/source/personal.go` | `dingtalk::event` |
| 以本人身份发消息 | `chat +messages-send` 等：`internal/shortcut/chat`、`internal/helpers/chat.go` | `dingtalk::chat` |
| 姓名 / 群名解析 | `internal/shortcut/targetresolver` | `dingtalk::resolver` |

完整介绍见 [docs/介绍.md](docs/介绍.md)；发送文本、图片、文件的说明见 [docs/发送消息.md](docs/发送消息.md)；和 dws 相比还有哪些功能没移植，见 [docs/移植对比.md](docs/移植对比.md)。

## 前置

- Rust 工具链（`cargo`，1.89+）
- Windows（登录态用 DPAPI 加密存在注册表，与 dws 相同；其他系统只适合开发调试）

## 登录

```bat
cargo build --release
:: 浏览器授权（默认）
target\release\ding-bot.exe login
:: 没有浏览器的环境用设备码
target\release\ding-bot.exe login --device
:: 查看登录态
target\release\ding-bot.exe status
```

登录态和 dws **完全共用**：

- 密文 token：`HKCU\Software\DwsCli\keychain\dws-cli`（DPAPI，当前 Windows 用户）
- 元数据：`%USERPROFILE%\.dws\profiles.json`、`token.json`（或 `%DWS_CONFIG_DIR%`）
- 刷新时持有 `%USERPROFILE%\.dws\.data.lock`，和 dws 互斥

所以已经 `dws auth login` 过的话不用再登录；ding-bot 刷新 token 后 dws 也能继续用（刷新会轮换 refresh token，两边写的是同一处）。

组织需要允许钉钉 CLI 访问，否则登录会报“当前组织未开放钉钉 CLI 访问”，需要管理员在开放平台开启。

## 运行

```bat
:: 先干跑，只记日志不发消息
target\release\ding-bot.exe --dry-run
:: 确认规则没问题后真跑
target\release\ding-bot.exe
:: 指定配置文件（logs/、.bot.lock、.bot.subscriptions.json 放在配置文件所在目录）
target\release\ding-bot.exe --config D:\bot\config.json
```

或双击 `start.cmd`。Ctrl+C 停止：取消本进程创建的事件订阅、关闭长连接。

日志在 `logs/YYYY-MM-DD.jsonl`（UTC 日期），每行一条 `dir=in/out/skip/fail` 记录。值为 null 的字段不写入。

## 配置（config.json）

| 字段 | 说明 |
|---|---|
| `configDir` / `profile` | 可选：登录态目录（默认与 dws 共用）；profile 选择器 `corpId` 或 `corpId:userId`（多组织时用） |
| `listen.kinds` | `["all-direct"]` 只监听单聊；加 `"all-group"` 监听所有群（默认不回群，见 `allowGroups`） |
| `listen.events` | 默认 `["message"]` |
| `listen.includeSelf` | 是否处理你自己发出的消息，默认 `false`。开启后自己发的消息也走规则（不受发送人白名单限制，群白名单 / 静默时段 / 限流照常），单聊里会回到这个会话而不是发给自己；程序自己发出的回复按指纹跳过，不会循环 |
| `reply.as` | 只支持 `user`（本人） |
| `reply.aiTag` | `false` 关闭 AI 角标 |
| `reply.maxLength` | 回复按字符截断的长度，默认 800 |
| `guard.replyToAll` | 是否回复所有人，默认 `false`。**空白名单 + false = 谁都不回（fail-closed）** |
| `guard.logContent` | 日志是否记录正文；`false` 只记长度 |
| `guard.quietHours` | 静默时段（本地时间），支持跨零点，如 `"23:30-08:00"` |
| `guard.cooldownSeconds` | 同一会话两次回复的最小间隔，默认 30 |
| `guard.maxRepliesPerHour` | 同一会话每小时最多回复次数，默认 40（防和对方机器人死循环） |
| `guard.allowSenders` | 白名单 openDingTalkId；非空时只回名单内的人 |
| `guard.blockSenders` | 黑名单 openDingTalkId |
| `guard.blockNameKeywords` | 发送人昵称包含这些词就跳过 |
| `guard.allowGroups` | 允许回复的群 conversation_id；空 = 群消息只记录不回复 |
| `guard.maxRestarts` | 建订阅 / 长连接连续失败的最大重试次数，默认 5 |
| `test.selfChatIds` | 允许自测的自聊会话 ID，配合 `--test-self` |
| `rules[].match` | 字符串或数组；普通字符串为包含匹配，`"/正则/flags"` 为正则（flags 为空时默认 `i`，支持 `i` `m` `s`） |
| `rules[].reply` | 支持 `${sender}`、`${content}`、`${time}` |
| `rules[].command` | 可选：执行命令，stdout 作为回复（接 LLM、查库）。`timeoutSeconds` 默认 30 |
| `defaultReply` | 没命中规则时的兜底回复；留空 = 只回规则命中的消息 |

dws-bot 的配置文件可以直接用，`dwsPath` 会被忽略。规则从上到下匹配，命中第一条即停。

### 命令规则的输入

为防止命令注入，消息内容**不会**拼进命令行（`${...}` 在 `command` 里不替换）。命令通过以下方式拿到消息：

- stdin：消息正文（UTF-8）
- 环境变量：`BOT_CONTENT`、`BOT_SENDER`、`BOT_SENDER_ID`、`BOT_CONVERSATION_ID`、`BOT_TIME`

Windows 下命令由 `cmd /C` 执行。不要在命令行里直接写 `%BOT_CONTENT%`，cmd 会先展开变量再解析，内容里的 `&`、`|` 仍会被当成命令。正确做法是在脚本里读 stdin 或环境变量：

```json
{ "match": "/^问(.+)/", "command": "python ask_llm.py", "timeoutSeconds": 60 }
```

## 工作原理

收消息（等价 `dws event +listen-im --kind all-direct -f ndjson`，但在进程内完成，没有 dws 的 `_bus` 守护进程）：

1. `POST https://mcp.dingtalk.com/dws/subscription/user` 按 EventKey 建订阅（如 `user_im_message_receive_o2o_all`）
2. `POST https://mcp.dingtalk.com/stream/connections/ticket` 取票，连 WebSocket
3. 每帧回 ACK；`SYSTEM ping` 原样回显，`disconnect` 重新取票重连；断线 1s→30s 指数退避
4. 按事件 ID 去重（8192 条），按 subscribe_id 路由，投影成与 dws NDJSON 相同的扁平记录
5. 退出时逆序取消订阅；异常退出遗留的订阅记在 `.bot.subscriptions.json`，下次启动先清理

发消息：MCP `tools/call` → `chat` 服务的 `send_personal_message`（JSON-RPC 2.0，`Authorization: Bearer` + `x-user-access-token`）。

处理顺序：原始事件 → 去重（10 分钟）→ 过滤自己发出的消息（`listen.includeSelf=true` 时放行，但跳过程序自己发出的回复）→ 中间件（白名单 fail-closed、群白名单、黑名单、白名单、昵称关键词、静默时段、限流）→ 规则 / 兜底 → 以本人身份回复（带幂等键 `uuid`，同一事件重复投递不会重发；服务端返回 “Request is repeated” 视为已发送）。

本人 openDingTalkId 通过通讯录搜索本人 userId 获得；探测不到时**拒绝启动**，避免误回自己的消息（开启 `includeSelf` 时仍要求能探测到，否则无法区分哪些是自己发的）。

## 自测（不用第二个号）

```bat
target\release\ding-bot.exe --test-self
```

只处理 `test.selfChatIds` 里的会话。会话 ID 可以从日志 `dir=in` 的 `conversationId` 里拿到。回复内容以指纹记住 2 分钟，不会对自己的回复再回复。

测试发送文本、图片、文件（只发给自己）：`cargo run --example send_test`，详见 [docs/发送消息.md](docs/发送消息.md)。

## 作为库使用

```rust
use ding_bot::guards::{self, RateLimit};
use ding_bot::{BotOptions, DingTalkBot, ListenSpec};
use regex::Regex;

let bot = DingTalkBot::new(BotOptions { dry_run: true, log_dir: Some("logs".into()), ..Default::default() });
bot.middleware(guards::direct_only());
bot.middleware(guards::rate_limit(RateLimit { cooldown_seconds: 30, max_per_hour: 40 }));
bot.hear(Regex::new(r"^查(.+)")?, |msg| async move { msg.reply(&format!("查 {}", msg.cap(1))).await; });
bot.fallback(|msg| async move { msg.reply("稍后回复").await; });
bot.start().await?;                          // 校验登录 + 探测本人 openDingTalkId
bot.listen(ListenSpec::new("all-direct"));   // 可多次调用，共用一条长连接
// ...
bot.stop().await;                            // 取消订阅
```

完整示例：`cargo run --example quickstart -- --dry-run`。加 `--include-self` 会连自己发的消息也处理（对应 `BotOptions::handle_self = true`）。

`handle_self` 开启后，本程序发出的内容会记 2 分钟指纹，回流的相同内容按 `self-echo` 跳过，所以不会自己回自己；自己在单聊里发的消息，回复会发回这个会话，而不是发给自己。

只想用底层能力（不要 bot 框架）：

```rust
let dt = ding_bot::DingTalk::new(None, None, std::time::Duration::from_secs(30));
let me = dt.whoami().await?;
let v = dt.call_tool("contact", "get_current_user_profile", serde_json::Value::Null).await?;
```

**Message**：字段 `text`、`sender`、`sender_id`、`conversation_id`、`message_id`、`is_group`、`is_self`、`quoted`、`forwarded`、`raw`；方法 `reply`、`reply_markdown`、`quote`（引用回复）、`react`、`unreact`、`mark_read`、`forward_to`、`cap(i)`、`skip(reason)`。

**DingTalkBot**（目标 `Target::OpenDingTalkId / UserId / Group / UserQuery / ChatQuery`），返回 `ApiResult { ok, data, error, error_code, dry_run, already_sent, tool, arguments }`：

| 方法 | MCP 工具 |
|---|---|
| `send_text` / `send_markdown` / `send_image` / `send_image_by_id` / `send_contact_card` | `chat/send_personal_message`（text / markdown / image / profile）；`send_image` 传本地图片路径，`send_image_by_id` 传已有 mediaId；`send_image` 和 markdown 里的本地图片先经 `dingtalk-file/upload_media` 上传（markdown ≤9 张，>2MiB 自动压缩） |
| `send_file` | `im/init_conversation_file_upload` → HTTP PUT → `im/commit_conversation_file_upload` → `send_personal_message`（file） |
| `send_group_invite` / `send_card` | `im/share_group_invite_url` / `im/create_and_send_a2ui_card` |
| `send_stream_card` / `update_stream_card` | `im/create_and_send_card` → `im/update_streaming_card`（自动拼 atTag、校验更新是否生效） |
| `send_to_name` / `send_to_group_name` / `broadcast` | 先解析姓名 / 群名，再 `send_personal_message` |
| `send_as_bot`（文本 / markdown / 图片 URL / 本地文件）/ `send_webhook` | `bot/send_robot_group_message`、`bot/batch_send_robot_msg_to_users` / `bot/send_message_by_custom_robot` |
| `reply`（引用；`in_thread` / `create_thread` 话题回复；`open_dingtalk_id` 单聊引用） | `im/list_messages_by_ids` →（`im/convert_message_to_thread`）→ `chat/send_personal_message` |
| `SendOptions.wait_delivery` | 轮询 `im/query_message_send_status`（≤8 次 / 2 秒），返回送达状态与 openMessageId |
| `recall` / `forward` / `add_reaction` / `remove_reaction` / `mark_read` | `im/recall_message` / `im/forward_message` / `im/add_emoji_reaction` / `im/remove_emoji_reaction` / `im/mark_message_read` |
| `get_messages` | `chat/list_conversation_message_v2`、`chat/list_individual_chat_message`：时间范围、升降序、自动翻页（毫秒游标续页、防停滞）、`max_items`、发送人过滤、reaction / 话题补查、资源下载 |
| `get_messages_by_ids` / `get_messages_by_ids_with` | `im/list_messages_by_ids`（无效 ID 二分隔离）+ 话题回复 / reaction 补查 |
| `search_messages` / `at_me_messages` | `im/search_messages`（自动翻页、姓名 / 群名解析、`list_messages_by_ids` 详情补全、reaction / 话题补查、has_reactions 过滤）/ `chat/search_at_me_message`（自动翻页、max_items） |
| `thread_replies` | `chat/list_topic_replies`（自动翻页、正序、reaction 补查） |
| `flag_messages` / `unflag_messages` / `flag_list` | `im/add_message_favorite` / `im/remove_message_favorite` / `im/list_message_favorites`（自动翻页 + 详情 / reaction / 话题补查） |
| `download_resource` | `im/get_resource_download_url` 或 `drive/download_file` → HTTPS 下载（校验资源属于消息、只写工作目录内、默认不覆盖、可分段续传） |
| 读取类的 `download: DownloadTo` | 自动识别消息里的图片 / 文件并批量下载，结果挂在 `resourceDownloads` |
| `unread_chats` / `recent_conversations` / `chat_list` / `my_groups` / `conversation_info` / `chat_members` / `top_conversations` | `chat/unread_message_conversation_list` / `chat/search_messages_by_time_range`（自动翻页、按会话聚合、总超时）/ `im/list_all_conversations`（自动翻页、类型过滤、排序）/ `im/list_my_groups_pagination`（自动翻页、类型过滤、max_items）/ `chat/get_conversation_info` / `chat/get_group_members` + `bot/list_group_bots` / `chat/list_top_conversations`（+ 逐个详情） |
| `set_top` / `chat_create`（含 `bots`）/ `add_bot_to_group` / `chat_rename` | `im/set_top_conversation` / `im/create_group_conversation` + `bot/add_robot_to_group` / `chat/update_group_name` |
| `event_list` / `event_status` / `event_stop` | 内置事件目录（75 个，与 dws 一致）+ `GET /dws/event/catalog` / `GET /dws/event/sublist`（状态 / 事件 / ID 过滤）/ `POST /dws/subscription/cancel` |
| `read(product, tool, args)` / `call_tool_write(label, product, tool, args)` | 任意 MCP 工具；后者受 `dry_run` 控制并写日志 |

内置中间件 `guards`：`direct_only`、`allow_groups`、`allow_senders`、`block_senders`、`block_name_keywords`、`quiet_hours`、`rate_limit`。

### 与 dws-bot 的 API 差异

- `BotOptions` 去掉 `dws_path` / `long_timeout`，新增 `config_dir`、`subscription_state_file`；`cwd` 是本地文件、图片、下载的根目录（只能访问它里面的相对路径）。`stop()`、`ListenerHandle::stop()` 变成 `async`。
- `RunResult` 改名 `ApiResult`（保留 `RunResult` 别名），没有 `stdout` / `stderr` / `args`，改为 `tool` / `arguments`。读取类结果不完整时 `ok=false`，已拿到的数据仍在 `data`（`failures` / `stopReason` 说明原因），和 dws 打印结果后非零退出一致。
- `run(args)` / `write(args)` 换成 `read(product, tool, args)` / `call_tool_write(..)`。
- dws-bot 的全部方法都已原生实现。dws 的 `--page-token` 历史游标（dws 自己编码的 token）没有照搬；续页请用返回里的 `nextPage.time` / `nextCursor`。

## 测试

```bat
:: 离线测试，不联网
cargo test
```

## 停止与清理

- Ctrl+C 会取消本进程创建的订阅并释放 `.bot.lock`。
- 进程被强杀时，订阅 ID 留在 `.bot.subscriptions.json`，下次启动自动取消。
- 也可以在代码里 `bot.event_status()` 查订阅、`bot.event_stop(Some(id))` 取消。

## 常见问题

| 现象 | 处理 |
|---|---|
| 启动报「未登录」 | `ding-bot login` |
| 登录报「组织未开放钉钉 CLI 访问」 | 组织管理员在钉钉开放平台开启 CLI 访问 |
| 报「已有实例在运行」 | 另一个实例持有 `.bot.lock`；确认进程已退出后再启动 |
| 收不到事件 | 看 `[stream]` 行是否 `ready`；`ding-bot status` 确认组织是你要的那个 |
| 发送失败 | 看日志 `dir=fail` 的 error；先用 `--dry-run` 看 `arguments` |
| 和 dws 同时监听 | 两边各有自己的订阅，可以并存；但不要两个程序都自动回复同一批消息 |

## 边界

- 能收到：你账号的全部单聊；开了 `all-group` 则是你所在所有群的消息。
- 回复身份是你本人，**别人看不出是自动的**。务必配好白名单和静默时段，避免对老板、客户乱回。
- 依赖钉钉开放的 MCP 网关与个人事件接口；协议是从 dws 源码移植的，服务端改协议时需要同步更新。
- 不是官方「机器人」产品：没有机器人资料卡，本质是程序代你收发。
