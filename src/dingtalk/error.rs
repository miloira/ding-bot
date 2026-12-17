//! 统一错误类型。

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// 没有登录态，需要 `dingtalk-bot login`（或 `dws auth login`）。
    NotLoggedIn,
    /// 登录态失效 / 无权限（HTTP 401/403、token 校验失败、刷新被拒）。
    Auth,
    /// 本地参数校验失败（未发出请求）。
    Validation,
    /// 姓名 / 群名解析失败（没找到、重名、候选不完整）。
    Resolution,
    /// 服务端返回业务错误（success=false、errorCode 等）。
    Business,
    /// HTTP / JSON-RPC 层错误。
    Api,
    /// 网络错误、超时。
    Network,
}

#[derive(Debug, Clone)]
pub struct DtError {
    pub kind: ErrorKind,
    /// 服务端错误码（如有）。
    pub code: Option<String>,
    pub message: String,
    pub http_status: Option<u16>,
}

impl DtError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        DtError {
            kind,
            code: None,
            message: message.into(),
            http_status: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        let c = code.into();
        if !c.is_empty() {
            self.code = Some(c);
        }
        self
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    pub fn not_logged_in(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotLoggedIn, msg)
    }
    pub fn auth(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Auth, msg)
    }
    pub fn validation(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Validation, msg)
    }
    pub fn resolution(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Resolution, msg)
    }
    pub fn business(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Business, msg)
    }
    pub fn api(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Api, msg)
    }
    pub fn network(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Network, msg)
    }

    /// 是否是 401 / 认证类错误（可以尝试强制刷新后重试一次）。
    pub fn is_auth(&self) -> bool {
        matches!(self.kind, ErrorKind::Auth | ErrorKind::NotLoggedIn)
    }

    /// 网络、超时、429、5xx 等可重试错误。
    pub fn is_transient(&self) -> bool {
        match self.kind {
            ErrorKind::Network => true,
            ErrorKind::Api => matches!(self.http_status, Some(408 | 425 | 429) | Some(500..=599)),
            _ => false,
        }
    }
}

impl fmt::Display for DtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.code {
            Some(c) => write!(f, "{} [{}]", self.message, c),
            None => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for DtError {}

impl From<reqwest::Error> for DtError {
    fn from(e: reqwest::Error) -> Self {
        let mut err = DtError::network(format!("网络请求失败: {}", strip_url(&e)));
        if let Some(s) = e.status() {
            err.http_status = Some(s.as_u16());
        }
        err
    }
}

/// reqwest 的错误信息会带完整 URL（可能含 ticket），去掉。
fn strip_url(e: &reqwest::Error) -> String {
    let s = e.to_string();
    match e.url() {
        Some(u) => s.replace(u.as_str(), "<url>"),
        None => s,
    }
}

pub type DtResult<T> = Result<T, DtError>;
