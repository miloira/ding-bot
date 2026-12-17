//! dws `whiteboard`（钉钉白板）原生移植。产品 ID `whiteboard`
//! （端点 `https://mcp-gw.dingtalk.com/server/whiteboard`，见 dws `pkg/edition/default.go`；
//! 不在 `config::ENDPOINTS` 里）。
//!
//! - [`core`]：`internal/whiteboard`（routing、OpenNodes 校验）与快捷命令共用的响应 / 回执 / 读回校验。
//! - [`text`]：`internal/whiteboard/opennodes` 的富文本校验 `ValidateText`。
//! - [`shortcuts`]：`whiteboard +query / +update`。
//! - [`diff`]：`whiteboard +diff`（只读本地差异预览）。
//! - [`insert_image`]：`whiteboard +insert-image`（本地 PNG/JPEG → 上传 → append → 读回）。
//! - [`render`]：`whiteboard render`（本地 SVG 预渲染，`internal/whiteboard/render`）。
//! - [`leaf`]：`internal/helpers/whiteboard*.go` 的 `whiteboard query / update / export / export-get /
//!   create-with-content / template {personal,team,public} {save,list,create}`。
pub mod core;
pub mod diff;
pub mod insert_image;
pub mod leaf;
pub mod render;
pub mod shortcuts;
pub mod text;

pub use self::core::UpdateTarget;
pub use diff::WhiteboardDiffOptions;
pub use insert_image::{WhiteboardInsertImageOptions, IMAGE_RECEIPT_DIR};
pub use leaf::{
    TemplateScope, WhiteboardCreateOptions, WhiteboardTemplateCreateOptions,
    WhiteboardTemplateListOptions,
};
pub use render::{WhiteboardRenderOptions, RENDERER_VERSION};
pub use shortcuts::{WhiteboardQueryOptions, WhiteboardUpdateOptions};
