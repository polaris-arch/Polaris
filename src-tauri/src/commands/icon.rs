//! 自定义应用图标缓存 command（配套 [`crate::icon_cache`]）。
//!
//! `cache_app_icon`：设定即缓存 —— 保存已预览或新下载的图片到 `<userData>/icons/`，返回本地缓存 ref
//! （`polaris-icon://c/<file>`）供前端写进 `preset.iconUrl`。失败返错误信封，前端回落存 remote URL
//! （旧行为）。**只在这一「设定时刻」联网**，正常渲染永不触网。

use tauri::State;

use crate::icon_cache;
use crate::response::ApiResponse;
use crate::runtime::AppRuntime;

/// 保存自定义应用图标，返回本地缓存 ref。
///
/// 前端 `api.icon.cacheAppIcon(appId, remoteUrl)` → 成功取 `data`（本地 ref）；失败 throw → 回落 remote URL。
#[tauri::command]
pub async fn cache_app_icon(
    state: State<'_, AppRuntime>,
    app_id: String,
    remote_url: String,
) -> Result<ApiResponse<String>, ()> {
    if app_id.trim().is_empty() {
        return Ok(ApiResponse::err("应用 ID 为空"));
    }
    if !icon_cache::is_http_url(&remote_url) {
        return Ok(ApiResponse::err("图标 URL 必须是 http/https"));
    }
    Ok(ApiResponse::from_result(
        icon_cache::save_selected_icon(&state, &app_id, &remote_url).await,
    ))
}
