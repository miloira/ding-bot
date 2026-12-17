//! dws `aitable` 产品中“仪表盘 / 图表 / 数据源同步 / 应用模式页面”部分的原生移植。
//!
//! 移植自 dws：
//! - 快捷命令 `internal/shortcut/aitable`：`aitable.go`（dashboard / chart 段）、`parity_dashboard.go`、
//!   `dashboard_contract.go`、`layout_diagnostics.go`、`layout_protocol.go`、`chart_batch.go`、
//!   `chart_templates.go`、`datasource.go`、`parity_app.go`；
//! - 原子命令 `internal/helpers`：`aitable.go`（dashboard / chart / datasource 组）、`aitable_app.go`、
//!   `aitable_app_readonly.go`、`aitable_improvements.go`（chart templates / batch-create、dashboard preview）、
//!   `aitable_chart_layout.go`、`aitable_component_contract_binding.go`、`aitable_dashboard_guard.go`、
//!   `aitable_datasource.go`；
//! - 协议校验 `internal/aitableprotocol`（根布局 12/48 列、布局诊断、图表模板 JSONC 投影、数据源配置）。
//!
//! 原子命令与快捷命令调用同一 MCP 工具且参数一致时合并成一个方法（取两者参数的并集、按快捷命令的校验）；
//! 行为差异明显的原子命令单独提供（方法名带 `_raw` 或使用原子命令自己的名字），见各方法注释。
//!
//! 产品 ID：`aitable`（主服务）与 `aitable-helper`（`align_dashboard`、`preview_dashboard_layout`），
//! 两者都在 `ENDPOINTS` 中。
pub(crate) mod common;
pub(crate) mod protocol;

pub mod app;
pub mod chart;
pub mod dashboard;
pub mod datasource;

pub use app::{
    AppBlockCreateOptions, AppBlockUpdateOptions, AppPageCreateRawOptions, AppPageUpdateRawOptions,
    AppUpdateOptions, AppWidgetCreateOptions, AppWidgetUpdateOptions,
};
pub use chart::{
    ChartBatchCreateOptions, ChartCreateOptions, ChartCreateRawOptions, ChartShareUpdateOptions,
    ChartTemplatesOptions, ChartUpdateOptions, ChartsCreateOptions,
};
pub use dashboard::{
    DashboardArrangeOptions, DashboardCreateOptions, DashboardCreateRawOptions,
    DashboardDiagnoseOptions, DashboardShareUpdateOptions, DashboardUpdateOptions,
};
pub use datasource::{DatasourceCreateOptions, DatasourceUpdateOptions};
