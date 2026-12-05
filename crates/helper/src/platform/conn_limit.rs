//! 连接并发闸（**mac / linux 两条 accept 腿共用**的纯逻辑，无 OS 调用）。
//!
//! ## 为什么要有这一层
//!
//! 两条 unix 腿的形态逐条同构：socket 0666（任何本地进程可连）+ **读 token / 鉴权
//! 之前**就把连接交给独立执行体（mac 是 `thread::spawn`，linux 是 `spawn_blocking`）。于是
//! 「连上 → 滴喂 → 不发完整帧」的无 token 进程能按连接数线性吃掉 helper 的执行体与 fd：
//! 5s 读超时只限制单连接寿命，不限制连接数。先发作的不是 EMFILE，而是**阻塞池饥饿**
//! （linux 的 `spawn_blocking` 池被占满后合法请求排队等不到），随后 fd 攥满才是 EMFILE。
//!
//! 闸必须落在**起执行体之前**：执行体一旦起了就已经被对端按住 5s，事后限流没有意义。
//!
//! ## 按对端 uid 分账
//!
//! 只有全局上限时，任何本地进程（含未授权 uid）都能独占全部许可，合法 app 的请求被快速失败拒掉。
//! 故两条腿在 accept 之后、起执行体之前先取内核给的对端 uid（不阻塞），判定是否已授权，再按下面
//! 两本账取许可：
//! - 已授权 uid（root 与授权名单内的 uid）：全局 [`MAX_CONCURRENT_CONNECTIONS`]，单 uid 至多
//!   [`MAX_CONNECTIONS_PER_UID`] —— 一个 uid 占不满全部许可，其他已授权 uid 仍能连上。
//! - 未授权 uid 与取不到凭证的连接：共用 [`MAX_UNAUTHORIZED_CONNECTIONS`] 个许可，满了当场关连接，
//!   **不占**已授权那本账。不直接全拒是因为现有协议允许它们连：linux 的 ping / version 在鉴权之前
//!   回答（任何持 socket 者可探活），mac 对未注册 uid 回 `ERR auth`；这两种回答保持不变。
//!
//! ## 为什么放在 `platform/`（不是某个平台子模块）
//!
//! 与 [`crate::platform::accept_retry`] 同一份理由：linux 模块在编 macOS 时不存在、macos 模块在编
//! linux 时不存在，两侧都够不着对方 ⇒ 共用点只能在这一层。本类型不碰 OS、不依赖任何平台原语
//! （只有 `Mutex` + `Arc`），故两条腿的行为由同一份单测钉住。Windows 腿受
//! `PIPE_INSTANCES = 4` 天然限流，不消费本模块。

use std::sync::{Arc, Mutex, PoisonError};

/// 已授权 uid 的在途连接总上限。
///
/// 值 **可调，无契约源**：Go 源无上限，本条是新增护栏。取 32 —— 客户端是单个 app、一请求一连接，
/// 正常在途并发个位数；同位点的 Windows 腿受 `PIPE_INSTANCES = 4` 天然限流，32 已宽它一个量级，
/// 不会误伤正常流量。两条腿取同一个值：口径分叉等于给「哪条腿更容易被打穿」留出无人看管的差异。
pub const MAX_CONCURRENT_CONNECTIONS: usize = 32;

/// 单个已授权 uid 的在途连接上限。
///
/// 取 8：app 正常在途并发个位数，Windows 腿全部客户端共用 4 个管道实例也够用，8 是它的两倍；
/// 同时 32 / 8 = 4，一个 uid 用满后还剩 24 个许可给其他已授权 uid。
pub const MAX_CONNECTIONS_PER_UID: usize = 8;

/// 未授权 uid（含取不到凭证）共用的在途连接上限。
///
/// 取 4（与 Windows `PIPE_INSTANCES` 同量级）：它们能拿到的回答只有 ping / version / 鉴权失败，
/// 都是一来一回的短连接，几个许可足够；被占满只影响未授权方自己。
pub const MAX_UNAUTHORIZED_CONNECTIONS: usize = 4;

/// 连接并发闸：拿到许可才起执行体，许可随执行体结束归还。
#[derive(Debug, Default)]
pub struct ConnLimiter {
    /// 每个在途连接一项：`Some(uid)` = 已授权 uid，`None` = 未授权或取不到凭证。
    /// 总长至多 32 + 4，线性扫描即可。
    live: Mutex<Vec<Option<u32>>>,
}

impl ConnLimiter {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// 取一个许可：`peer` 为已授权 uid 传 `Some(uid)`，否则传 `None`。超限返回 `None`。
    ///
    /// **快速失败**（不排队、不阻塞 accept 循环）：排队等于把耗尽从执行体搬到队列，攻击面不变；
    /// 而阻塞 accept 会让合法客户端也连不上。
    pub fn try_acquire(self: &Arc<Self>, peer: Option<u32>) -> Option<ConnPermit> {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        let admitted = match peer {
            Some(_) => {
                live.iter().filter(|p| p.is_some()).count() < MAX_CONCURRENT_CONNECTIONS
                    && live.iter().filter(|&&p| p == peer).count() < MAX_CONNECTIONS_PER_UID
            }
            None => live.iter().filter(|p| p.is_none()).count() < MAX_UNAUTHORIZED_CONNECTIONS,
        };
        admitted.then(|| {
            live.push(peer);
            ConnPermit {
                limiter: Arc::clone(self),
                peer,
            }
        })
    }

    /// 当前在途连接数（两本账合计；观测/单测用）。
    #[must_use]
    pub fn live(&self) -> usize {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// 在途连接许可：drop 即归还。
///
/// 必须是 RAII 而不是手工加减：连接执行体可能在处理的任意一步 panic 退出，手工归还会漏，
/// 漏几次就把闸门永久关死（比没有闸更糟）。
#[derive(Debug)]
pub struct ConnPermit {
    limiter: Arc<ConnLimiter>,
    peer: Option<u32>,
}

impl Drop for ConnPermit {
    fn drop(&mut self) {
        let mut live = self
            .limiter
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = live.iter().position(|&p| p == self.peer) {
            live.swap_remove(i);
        }
    }
}

#[cfg(test)]
mod tests;
