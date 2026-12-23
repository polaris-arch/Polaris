//! Process-owned dashboard launch data. Only the trusted host installer
//! consumes the document-start script. This is not IPC or a renderer model.

use std::sync::Arc;

use serde_json::json;

use super::ApiRelayEpoch;

/// Constructed only by the owner from a generation-verified running Core
/// baseline; the raw credential is never an independent host field.
pub(crate) struct VerifiedDashboardEndpoint {
    epoch: Arc<ApiRelayEpoch>,
    port: u16,
    secret: String,
    enabled: bool,
}

impl VerifiedDashboardEndpoint {
    pub(super) fn new(epoch: Arc<ApiRelayEpoch>, port: u16, secret: String, enabled: bool) -> Self {
        Self {
            epoch,
            port,
            secret,
            enabled,
        }
    }

    pub(crate) fn epoch(&self) -> &Arc<ApiRelayEpoch> {
        &self.epoch
    }

    // The shared acceptance fixture checks the published serving state without
    // constructing the credential-bearing launch document.
    #[cfg(any(
        test,
        all(desktop, feature = "native-production-verification", debug_assertions)
    ))]
    pub(crate) fn enabled_for_native_verification(&self) -> bool {
        self.enabled
    }

    pub(crate) fn into_launch_document(
        self,
        language: &'static str,
    ) -> Option<DashboardLaunchDocument> {
        if !self.enabled {
            return None;
        }
        let bare = format!("127.0.0.1:{}", self.port);
        let origin = format!("http://{bare}");
        Some(DashboardLaunchDocument {
            epoch: self.epoch,
            page_url: format!("{origin}/dashboard/"),
            allowed_http_prefix: format!("{origin}/"),
            preload_script: build_dashboard_preload_script(&bare, &self.secret, language),
        })
    }
}

/// One opaque host launch document; deliberately not Debug or serializable.
/// The host must recheck its epoch at build and during navigation.
pub(crate) struct DashboardLaunchDocument {
    epoch: Arc<ApiRelayEpoch>,
    page_url: String,
    allowed_http_prefix: String,
    preload_script: String,
}

impl DashboardLaunchDocument {
    pub(crate) fn epoch(&self) -> &Arc<ApiRelayEpoch> {
        &self.epoch
    }

    pub(crate) fn page_url(&self) -> &str {
        &self.page_url
    }

    pub(crate) fn allowed_http_prefix(&self) -> &str {
        &self.allowed_http_prefix
    }

    pub(crate) fn preload_script(&self) -> &str {
        &self.preload_script
    }
}

/// 构造面板 preload 脚本（注入 localStorage 后端连接）。payload 经 serde_json **双重序列化**嵌为 JS 字符串字面量
/// （secret 含引号/反斜杠也不破——serde 产的字符串本身即合法 JS 字面量），杜绝脚本注入。对齐 上游 `dashboard-preload.ts`。
fn build_dashboard_preload_script(bare_url: &str, secret: &str, lang: &str) -> String {
    // 单一 server（id 固定即可，面板按 activeId 选中）。
    const SERVER_ID: &str = "polaris";
    let servers_val = json!({
        "servers": [{ "id": SERVER_ID, "name": "", "url": bare_url, "secret": secret }],
        "activeId": SERVER_ID,
    });
    let legacy_val = json!({ "url": bare_url, "secret": secret });
    // localStorage 值须为 string → 先 stringify 成 JSON 字符串，再序列化成 JS 字符串字面量嵌入脚本。
    let servers_lit =
        serde_json::to_string(&servers_val.to_string()).unwrap_or_else(|_| "\"\"".into());
    let legacy_lit =
        serde_json::to_string(&legacy_val.to_string()).unwrap_or_else(|_| "\"\"".into());
    let lang_lit = serde_json::to_string(lang).unwrap_or_else(|_| "\"en\"".into());
    let origin_lit = json!(format!("http://{bare_url}"));
    format!(
        "(function(){{try{{if(window.location.origin!=={origin_lit})return;var ls=window.localStorage;if(!ls)return;\
ls.setItem('sing-box-dashboard.servers',{servers_lit});\
ls.setItem('sing-box-dashboard.server',{legacy_lit});\
if(!ls.getItem('sing-box-dashboard.language')){{ls.setItem('sing-box-dashboard.language',{lang_lit});}}\
}}catch(e){{}}}})();"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// preload 脚本：写两个权威键 + 语言键；且**含引号的 secret 经双重序列化后不破坏脚本**（防注入）。
    /// 变异门：把 `serde_json::to_string(&…to_string())` 退成裸拼接 → 含 `"` 的 secret 会截断字面量 →
    /// 解析出的 JSON 不再含完整 secret → 下面 `payload["secret"]` 断言转红。
    #[test]
    fn dashboard_preload_script_injects_keys_and_escapes_secret() {
        let evil_secret = r#"a"b\c'd"#; // 引号 + 反斜杠 + 单引号
        let s = build_dashboard_preload_script("127.0.0.1:9090", evil_secret, "zh-Hans");
        assert!(s.contains("sing-box-dashboard.servers"));
        assert!(s.contains("sing-box-dashboard.server'"), "须写旧版迁移键");
        assert!(s.contains("sing-box-dashboard.language"));
        let origin_check = s
            .find("window.location.origin!==\"http://127.0.0.1:9090\"")
            .unwrap();
        assert!(origin_check < s.find("window.localStorage").unwrap());

        // 提取 servers setItem 的 JS 字面量 → 反序列化两层 → 校验 secret/url 完整无损。
        let marker = "ls.setItem('sing-box-dashboard.servers',";
        let start = s.find(marker).unwrap() + marker.len();
        let rest = &s[start..];
        let end = rest.find(");").unwrap();
        let js_literal = &rest[..end]; // 形如 "{\"servers\":[…]}"（含外层引号的 JS 字符串字面量）
        let inner_json: String =
            serde_json::from_str(js_literal).expect("外层字面量应为合法 JSON 字符串");
        let payload: Value = serde_json::from_str(&inner_json).expect("内层应为合法 JSON");
        assert_eq!(payload["activeId"], "polaris");
        assert_eq!(payload["servers"][0]["url"], "127.0.0.1:9090");
        assert_eq!(
            payload["servers"][0]["secret"], evil_secret,
            "含引号/反斜杠的 secret 须原样无损（双重序列化防注入）"
        );
    }

    #[test]
    fn only_an_enabled_endpoint_prepares_the_original_same_origin_document() {
        let epoch = Arc::new(ApiRelayEpoch::default());
        let disabled = VerifiedDashboardEndpoint::new(epoch.clone(), 9090, "fixture".into(), false);
        assert!(disabled.into_launch_document("en").is_none());
        let enabled = VerifiedDashboardEndpoint::new(epoch.clone(), 9090, "fixture".into(), true);
        assert!(Arc::ptr_eq(enabled.epoch(), &epoch));
        let launch = enabled
            .into_launch_document("en")
            .expect("enabled dashboard");
        assert!(Arc::ptr_eq(launch.epoch(), &epoch));
        assert_eq!(launch.page_url(), "http://127.0.0.1:9090/dashboard/");
        assert_eq!(launch.allowed_http_prefix(), "http://127.0.0.1:9090/");
        assert_eq!(
            launch.preload_script(),
            build_dashboard_preload_script("127.0.0.1:9090", "fixture", "en"),
        );
        for (port, secret) in [(9091, "fixture"), (9090, "replacement")] {
            let replacement =
                VerifiedDashboardEndpoint::new(epoch.clone(), port, secret.into(), true)
                    .into_launch_document("en")
                    .expect("enabled replacement");
            assert_ne!(launch.preload_script(), replacement.preload_script());
        }
    }
}
