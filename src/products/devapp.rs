//! dws `devapp`（钉钉开放平台开发者应用）原生移植。
//!
//! - [`shortcuts`]：`internal/shortcut/devapp` 的 `devapp +list / +get / ... / +version-status`（产品 `devapp`）。
//! - [`app`]：`internal/helpers/devapp*.go` 的 `dev app ...` 原子命令（产品 `devapp`）。
//! - [`liteapp`]：`dev liteapp ...`（`internal/helpers/dev_liteapp.go`）。
//! - [`event`]：`dev event ...`（应用事件定义配置，`internal/helpers/devevent*.go`，产品 `devapp`）。
//! - [`mcp`]：`dev mcp ...`（MCP 服务 / 工具配置，`internal/helpers/dev_mcp*.go`，产品 `mcpdev`）。
//!
//! `devapp` 端点在 dws 里是 `<MCP 网关>/server/op-app`，`mcpdev` 是
//! `<MCP 网关>/server/62445d67b5b7971653fbd0f7c8092ee3b9ca59ce51a15ad0a1e0c0d7aac4ede5`（`internal/app/direct_runtime.go`）。
pub mod app;
pub mod event;
pub mod liteapp;
pub mod mcp;
pub mod shortcuts;
