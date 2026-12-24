//! Shared operation responses for the native app and its runtime.

#![forbid(unsafe_code)]

#[derive(Debug, Clone)]
pub struct ApiResponse<T> {
    pub success: bool,
    pub data: Option<T>,
    pub error: Option<String>,
    pub code: Option<String>,
}

impl<T> ApiResponse<T> {
    /// Reports success and returns the requested data.
    pub fn ok(data: T) -> Self {
        Self {
            success: true,
            data: Some(data),
            error: None,
            code: None,
        }
    }

    /// Reports a failure with a message.
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            success: false,
            data: None,
            error: Some(message.into()),
            code: None,
        }
    }

    /// Reports a failure with a code callers can handle.
    pub fn err_with_code(message: impl Into<String>, code: impl Into<String>) -> Self {
        Self {
            success: false,
            data: None,
            error: Some(message.into()),
            code: Some(code.into()),
        }
    }

    /// Converts a fallible operation into an app response.
    #[cfg(any(desktop, target_os = "android", test))]
    pub fn from_result<E: std::fmt::Display>(result: Result<T, E>) -> Self {
        match result {
            Ok(v) => Self::ok(v),
            Err(e) => Self::err(format!("{e}")),
        }
    }
}

/// Reports success for an operation with no data to return.
pub fn ok_void() -> ApiResponse<()> {
    ApiResponse {
        success: true,
        data: None,
        error: None,
        code: None,
    }
}
