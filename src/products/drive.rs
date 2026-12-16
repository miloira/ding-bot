//! dws `drive`（钉盘）原生移植：`internal/helpers/drive*.go` 的 `drive <子命令>` 与
//! `internal/shortcut/drive`（以及 `smart/find_file.go`）的 `drive +xxx` 快捷命令。
//!
//! - [`leaf`]：`drive list / info / download / upload / search / copy / move / permission * / publish * /
//!   recycle * / star * / quota / task / export ...`，基本透传 MCP 结果。
//! - [`shortcuts`]：`drive +list / +download / +upload / +copy ...`，严格响应校验与写后读回。
//! - [`comment`]：`drive comment *`（`doc-comment` MCP）。
//! - [`mirror`]：`drive status / pull / push / sync`（本地与钉盘文件夹比较 / 同步）。
//!
//! 所有本地路径（上传、下载、镜像）都限制在 `options().cwd` 内。方法名以 `drive_` 开头；
//! 与普通子命令重名的快捷命令读用 `_strict`、写用 `_verified` 后缀。

pub mod comment;
pub(crate) mod common;
pub mod leaf;
pub mod mirror;
pub mod shortcuts;
pub(crate) mod transfer;

pub use comment::DriveCommentListOptions;
pub use leaf::{
    DriveDownloadOptions, DriveExportOptions, DriveListOptions, DrivePermissionOptions,
    DriveRecentOptions, DriveSearchOptions, DriveShareScopeOptions, DriveStarListOptions,
    DriveUploadOptions,
};
pub use mirror::{DriveMirrorOptions, DriveStatusOptions, DriveSyncOptions};
pub use shortcuts::{
    DriveInspectOptions, DriveListStrictOptions, DriveRecentStrictOptions,
    DriveSearchStrictOptions, DriveUploadStrictOptions,
};
