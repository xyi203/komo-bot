//! HTTP 和内置工具共用的操作错误。

use komo_kernel::protocol::config::KeyPath;
use komo_kernel::protocol::http::{ApiError, ErrorCode};
use komo_kernel::traits::{GatewayError, RepoError, StoreError};

pub(crate) type OperationResult<T> = Result<T, OperationError>;

/// 公开只为 `reload::reload` 这类对外函数的返回类型能写出来（集成测试要读 `code()`）；字段仍在 crate 内。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationError(pub(crate) ApiError);

impl OperationError {
    pub fn code(&self) -> ErrorCode {
        self.0.code
    }

    /// 线上形态的错误（含 `keys` 定位）。
    pub fn api_error(&self) -> &ApiError {
        &self.0
    }

    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self(ApiError::new(code, message))
    }

    pub(crate) fn not_found(what: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::NotFound, format!("找不到 {what}"))
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// 这个会话不接受新输入（§8.10）：**说清楚是哪种状态**——`closing`（还在
    /// 服务、只是不收新活）、`deleted`（逻辑删除完成）、`purged`（内容已回收）三句话
    /// 对操作者意味着三件不同的事。
    pub(crate) fn session_not_open(state: komo_kernel::types::status::SessionState) -> Self {
        let what = match state {
            komo_kernel::types::status::SessionState::Active => "接受输入",
            komo_kernel::types::status::SessionState::Closing => {
                "正在关闭（`closing`）：未完成的 Run 照常跑完，但不再接受新输入"
            }
            komo_kernel::types::status::SessionState::Deleted => {
                "已逻辑删除（`deleted`）：要接着用它得先明确恢复，不是「重新开始」"
            }
            komo_kernel::types::status::SessionState::Purged => {
                "内容已回收（`purged`）：只剩墓碑行，不接受任何新内容"
            }
        };
        OperationError::new(
            ErrorCode::Conflict,
            format!("这个会话当前状态是 {}（{what}）", state.as_str()),
        )
    }

    /// 配置校验不过：带上键名定位，**不带值**（§3 第 3 步）。
    pub(crate) fn config_invalid(message: impl Into<String>, keys: Vec<KeyPath>) -> Self {
        let mut failure = OperationError::new(ErrorCode::ConfigInvalid, message);
        failure.0.keys = keys;
        failure
    }
}

impl From<StoreError> for OperationError {
    fn from(error: StoreError) -> Self {
        let code = match &error {
            StoreError::NotFound { .. } => ErrorCode::NotFound,
            StoreError::VersionConflict { .. } => ErrorCode::VersionConflict,
            StoreError::Corrupt(_) => ErrorCode::Corrupt,
            StoreError::Io(_) | StoreError::Contended | StoreError::Other(_) => ErrorCode::Internal,
        };
        OperationError::new(code, error.to_string())
    }
}

impl From<RepoError> for OperationError {
    fn from(error: RepoError) -> Self {
        let code = match &error {
            RepoError::NotFound { .. } => ErrorCode::NotFound,
            RepoError::VersionConflict { .. } => ErrorCode::VersionConflict,
            RepoError::Contended | RepoError::Other(_) => ErrorCode::Internal,
        };
        OperationError::new(code, error.to_string())
    }
}

impl From<GatewayError> for OperationError {
    fn from(error: GatewayError) -> Self {
        match error {
            GatewayError::Unauthorized => {
                OperationError::new(ErrorCode::Unauthorized, "未认证".to_string())
            }
            GatewayError::NotFound { what } => OperationError::not_found(what),
            GatewayError::InvalidRequest(message) => OperationError::invalid(message),
            GatewayError::Store(error) => error.into(),
            GatewayError::Repo(error) => error.into(),
            GatewayError::Internal(message) => OperationError::new(ErrorCode::Internal, message),
        }
    }
}

impl From<crate::service::durable::SessionError> for OperationError {
    fn from(error: crate::service::durable::SessionError) -> Self {
        use crate::service::durable::SessionError;
        match error {
            SessionError::NotFound(what) => OperationError::not_found(what),
            SessionError::Invalid(message) => OperationError::invalid(message),
            SessionError::NotOpen(state) => OperationError::session_not_open(state),
            SessionError::Busy(message) | SessionError::Conflict(message) => {
                OperationError::new(ErrorCode::Conflict, message)
            }
            SessionError::RequestKeyConflict(key) => OperationError::new(
                ErrorCode::RequestKeyConflict,
                format!("请求键 {key} 已经用于另一条内容不同的输入"),
            ),
            SessionError::Internal(message) => OperationError::new(ErrorCode::Internal, message),
        }
    }
}
