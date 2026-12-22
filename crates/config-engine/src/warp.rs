//! Cloudflare WARP 节点身份判定（`ui/src/domain/warp.ts` 的 Rust 对应物）。
//!
//! 与 UI 共用判据。早期 WARP 节点没有 warpDevice，仍需用地址识别正确的 MTU 和出口行为。
//!
//! # 常量归属
//!
//! [`WARP_ENDPOINT_DOMAIN`] 的 Rust 唯一定义在本模块，`polaris-mesh` 从这里再导出
//! （`polaris-mesh` 依赖 `polaris-config-engine`，反向会成环）。[`WARP_MTU`] 同样归生成配置的
//! config-engine 所有，注册服务不再把默认值塞进草稿。**别在 mesh 侧重新写一份字面量**。

#![forbid(unsafe_code)]

use crate::user_config::server_config::{Protocol, ServerConfig};

/// WARP 端点域名锚点：注册响应给出的 endpoint 均属此域（engage / 162.159.x 走 `*.cloudflareclient.com`）。
/// 前端同名常量在 `ui/src/domain/warp.ts`。
pub const WARP_ENDPOINT_DOMAIN: &str = "cloudflareclient.com";

/// WARP 接口的缺省 MTU。显式配置仍优先；普通 WireGuard 使用 sing-box 的 1408 缺省值。
pub const WARP_MTU: u32 = 1280;

/// 判定 WireGuard 节点是否为 Cloudflare WARP。前端 `isWarpServer`（`ui/src/domain/warp.ts`）的逐字对应物。
///
/// **鲁棒**：新节点带自删凭据 `warpDevice`，但旧 / 导入 / 从 上游 迁移的 WARP 节点无此标记
/// → 必须同时按端点域名兜底。
pub fn is_warp_server(server: &ServerConfig) -> bool {
    if server.protocol != Protocol::Wireguard {
        return false;
    }
    if server
        .wireguard_settings
        .as_ref()
        .is_some_and(|w| w.warp_device.is_some())
    {
        return true;
    }
    server.address.to_lowercase().contains(WARP_ENDPOINT_DOMAIN)
}

#[cfg(test)]
mod tests;
