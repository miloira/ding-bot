//! dws `aitable`（AI 表格）记录 / 附件 / 导入导出 / 查询部分的原生移植：
//! `internal/shortcut/aitable` 的 `+record-* / +read-batch / +data-query / +attachment-* / +export-data /
//! +import-*` 快捷命令，以及 `internal/helpers/aitable*.go` 中 `record / attachment / export / import /
//! comment / psql` 原子命令。
//!
//! - `query`：查询与统计（有界分页、按 ID 分片、视图转换、NDJSON 导出、聚合、psql）。
//! - `write`：分片写入 + 读回验证、唯一键 upsert、clientToken 对账、主键文档。
//! - `attachment`：附件凭证、上传落单元格、删除、下载。
//! - `io`：导出续等、导入上传 / 触发 / 闭环。
//! - `comment`：记录评论。
//!
//! 方法名统一以 `aitable_` 开头；与原子命令同名的快捷命令读用 `_strict`、写用 `_verified` 后缀。
//! 复合命令返回 `aitable.composite.v1` 回执（`data`），失败时 `ok=false` 且回执仍在 `data` 中。
//! 本地文件读写限制在 `options().cwd` 内。
mod attachment;
mod comment;
pub(crate) mod common;
mod io;
mod query;
mod verify;
mod write;

pub use attachment::{AitableAttachmentPutOptions, AitableAttachmentRemoveOptions};
pub use comment::AitableCommentWriteOptions;
pub use io::{AitableExportDataOptions, AitableImportDataOptions, AitableImportFileOptions};
pub use query::{
    AitablePsqlOptions, AitableRecordGroupStatsOptions, AitableRecordQueryOptions,
    AitableRecordQueryStrictOptions, AitableRecordStatsOptions,
};
pub use write::{
    AitableRecordBulkPatchOptions, AitableRecordCreateSubOptions, AitableRecordUpsertByKeyOptions,
};
