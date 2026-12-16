//! dws `whiteboard`（钉钉白板）原生移植。产品 ID `whiteboard`
//! （端点 `https://mcp-gw.dingtalk.com/server/whiteboard`，见 dws `pkg/edition/default.go`；
//! 不在 `config::ENDPOINTS` 里）。
//!
//! - [`core`]：`internal/whiteboard`（routing、OpenNodes 校验）与快捷命令共用的响应 / 回执 / 读回校验。
//! - [`shortcuts`]：`whiteboard +query / +update`。
//! - [`leaf`]：`internal/helpers/whiteboard*.go` 的 `whiteboard query / update / export / export-get /
//!   create-with-content / template {personal,team,public} {save,list,create}`。
//!
//! 未移植：`+diff`、`+insert-image`、`render`（本地 SVG 预渲染）。
pub mod core;
pub mod leaf;
pub mod shortcuts;

pub use self::core::UpdateTarget;
pub use leaf::{
    TemplateScope, WhiteboardCreateOptions, WhiteboardTemplateCreateOptions,
    WhiteboardTemplateListOptions,
};
pub use shortcuts::{WhiteboardQueryOptions, WhiteboardUpdateOptions};
