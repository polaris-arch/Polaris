//! Windows 网络变化订阅。
//!
//! 接口、单播地址和路由变化共用一个去抖窗口。容量 1 通道只承担唤醒，
//! 本窗事实全部落在一份互斥保护的 [`PendingNetworkChanges`] 上。

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};

use polaris_platform_events::RoutePrefix;
use tokio::sync::mpsc::{self, Receiver, Sender};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, ConvertInterfaceAliasToLuid, ConvertInterfaceIndexToLuid,
    ConvertInterfaceLuidToAlias, ConvertInterfaceLuidToIndex, NotifyIpInterfaceChange,
    NotifyRouteChange2, NotifyUnicastIpAddressChange, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW,
    MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC};

struct CallbackContext {
    sender: Sender<()>,
    /// 本去抖窗口内累计的全部网络事实。**只此一份、只此一把锁**：事件类型位与其前缀集合是同一条
    /// 事实的两半，拆成两个同步原语（原子位 + 另一把锁）后，任何一侧先写完就出现「有前缀但没有
    /// route 位」或「有 route 位但前缀已被上一窗取走」的撕裂窗口，两窗都会被 `route_replan_needed`
    /// 判成无关而整条丢掉路由信号。合并成一个类型后，撕裂在类型层面不可表达——读侧拿到的永远是
    /// 某次回调**写完之后**的完整快照，不依赖任何跨原语的顺序推理。
    pending: Mutex<PendingNetworkChanges>,
    /// 本会话 Polaris TUN 的别名与索引（热改名窗口期新旧两个名字都在）。该接口自身批量安装/删除的
    /// /1、DNS 与 LAN 路由不能反过来触发 Polaris 重启；物理接口及其它 VPN 的事件仍完整上送。
    ignored: Arc<crate::runtime::proxy::ManagedTunAliases>,
}

#[derive(Debug, Default)]
pub(crate) struct PendingNetworkChanges {
    pub(crate) interface: bool,
    pub(crate) route: bool,
    pub(crate) route_prefixes: BTreeSet<RoutePrefix>,
    pub(crate) route_unknown: bool,
}

/// 句柄用 `usize` 保存，使 guard 可跨 Tokio worker。所有订阅取消后才释放回调上下文。
pub(crate) struct NetworkChangeSubscription {
    handles: Vec<usize>,
    context: Option<Box<CallbackContext>>,
}

impl NetworkChangeSubscription {
    fn register(
        &mut self,
        name: &str,
        notify: impl FnOnce(*mut HANDLE) -> u32,
    ) -> Result<(), String> {
        let mut handle = std::ptr::null_mut();
        let result = notify(&mut handle);
        if result != ERROR_SUCCESS {
            return Err(format!(
                "{name} 失败（win32={result}）：{}",
                std::io::Error::from_raw_os_error(result as i32)
            ));
        }
        self.handles.push(handle as usize);
        Ok(())
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, PendingNetworkChanges> {
        self.context
            .as_ref()
            .expect("subscription context exists until drop")
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// 仅地址变化时只唤醒断网后的复查。在线时轮替临时地址不应重算绑定或重灌 DNS。
    pub(crate) fn should_observe(&self, offline: bool) -> bool {
        let pending = self.pending();
        offline || pending.interface || pending.route
    }

    pub(crate) fn take_pending(&self) -> PendingNetworkChanges {
        std::mem::take(&mut *self.pending())
    }

    /// 回调 context 的稳定地址。测试用它以**生产同一条路径**驱动 `unsafe extern "system"` 回调，
    /// 而不是绕开回调直接改状态。
    #[cfg(test)]
    fn context_ptr(&self) -> *const c_void {
        let context: &CallbackContext = self
            .context
            .as_ref()
            .expect("subscription context exists until drop");
        (context as *const CallbackContext).cast::<c_void>()
    }
}

#[allow(
    unsafe_code,
    reason = "cancels each Windows notification HANDLE before freeing callback context"
)]
impl Drop for NetworkChangeSubscription {
    fn drop(&mut self) {
        let mut cancelled = true;
        for &handle in &self.handles {
            let handle = handle as HANDLE;
            if !handle.is_null() {
                // SAFETY: 每个 handle 仅由对应 Notify* API 创建，并由本 guard 唯一取消一次；全部取消
                // 返回后才释放共同 context，回调不会访问悬空地址。
                let result = unsafe { CancelMibChangeNotify2(handle) };
                if result != ERROR_SUCCESS {
                    cancelled = false;
                    log::error!(
                        "CancelMibChangeNotify2 失败（win32={result}）→ 为防回调悬空保留 context 至进程退出"
                    );
                }
            }
        }
        if !cancelled {
            // 注销失败意味着 OS 仍可能持有 callback context；释放会形成 UAF。此时只能把这份很小的
            // context 提升为进程级资源，随进程退出由 OS 回收。正常注销路径零泄漏。
            if let Some(context) = self.context.take() {
                let _ = Box::leak(context);
            }
        }
    }
}

#[allow(
    unsafe_code,
    reason = "reads the interface index supplied by NotifyIpInterfaceChange"
)]
unsafe extern "system" fn interface_changed(
    context: *const c_void,
    row: *const MIB_IPINTERFACE_ROW,
    _notification_type: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: 行仅在同步回调期间有效。context 由订阅持有。
    unsafe { wake_interface(context, row.as_ref().map(|r| r.InterfaceIndex), true) }
}

#[allow(
    unsafe_code,
    reason = "reads the interface index supplied by NotifyUnicastIpAddressChange"
)]
unsafe extern "system" fn address_changed(
    context: *const c_void,
    row: *const MIB_UNICASTIPADDRESS_ROW,
    _notification_type: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: 与接口事件共用索引过滤。回调只负责唤醒，去抖后再读完整的地址状态。
    unsafe { wake_interface(context, row.as_ref().map(|r| r.InterfaceIndex), false) }
}

#[allow(
    unsafe_code,
    reason = "uses the boxed context held until callbacks are cancelled"
)]
unsafe fn wake_interface(context: *const c_void, index: Option<u32>, interface_changed: bool) {
    // SAFETY: context 来自 Box，所有订阅都取消前由 guard 持有。
    let Some(context) = (unsafe { context.cast::<CallbackContext>().as_ref() }) else {
        return;
    };
    if index.is_some_and(|i| context.ignored.ignores(i, interface_index_to_alias)) {
        return;
    }
    if interface_changed {
        let mut pending = context
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.interface = true;
    }
    // 唤醒必须在锁外：`try_send` 会走 tokio 的通道内部同步，持 Windows 回调栈上的锁去调它，等于
    // 把两把无序关系的锁叠在同一个 OS 回调线程上。
    let _ = context.sender.try_send(());
}

#[allow(
    unsafe_code,
    reason = "Windows callback context points to the Arc held by the subscription"
)]
unsafe extern "system" fn route_changed(
    context: *const c_void,
    row: *const MIB_IPFORWARD_ROW2,
    _notification_type: MIB_NOTIFICATION_TYPE,
) {
    if context.is_null() {
        return;
    }
    // SAFETY: 各回调共享一个由 guard 管理的稳定 context。
    let context = unsafe { &*context.cast::<CallbackContext>() };
    let prefix = if row.is_null() {
        None
    } else {
        // SAFETY: 非空 row 由 NotifyRouteChange2 在本次同步回调期间提供完整结构体。
        if context.ignored.ignores(
            // SAFETY: 同上。
            unsafe { (*row).InterfaceIndex },
            interface_index_to_alias,
        ) {
            return;
        }
        // SAFETY: 与上句相同；只在同步回调存活期复制目标前缀，不保留 OS 指针。
        unsafe { route_prefix_from_row(&*row) }
    };
    {
        let mut pending = context
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.route = true;
        match prefix {
            Some(prefix) => {
                pending.route_prefixes.insert(prefix);
            }
            None => pending.route_unknown = true,
        }
    }
    // 同 `interface_changed`：唤醒在锁外。
    let _ = context.sender.try_send(());
}

#[allow(
    unsafe_code,
    reason = "copies the typed destination prefix supplied synchronously by NotifyRouteChange2"
)]
unsafe fn route_prefix_from_row(row: &MIB_IPFORWARD_ROW2) -> Option<RoutePrefix> {
    let prefix = &row.DestinationPrefix;
    // SAFETY: SOCKADDR_INET 的活动成员由 si_family 指示；结构体来自 Windows IP Helper API。
    match unsafe { prefix.Prefix.si_family } {
        AF_INET => {
            // SAFETY: family=AF_INET，读取 Ipv4 union member 与其中网络字节序地址有效。
            let raw = unsafe { prefix.Prefix.Ipv4.sin_addr.S_un.S_addr };
            RoutePrefix::new(
                IpAddr::V4(Ipv4Addr::from(raw.to_ne_bytes())),
                prefix.PrefixLength,
            )
        }
        AF_INET6 => {
            // SAFETY: family=AF_INET6，读取 Ipv6 union member与 16 字节地址有效。
            let bytes = unsafe { prefix.Prefix.Ipv6.sin6_addr.u.Byte };
            RoutePrefix::new(IpAddr::V6(Ipv6Addr::from(bytes)), prefix.PrefixLength)
        }
        _ => None,
    }
}

/// 回调里把未登记的接口索引反查成别名，认出热改名后新建的 TUN。接口已删除时查不到，返回 None；
/// 这类删除事件靠创建时记下的索引过滤。
#[allow(
    unsafe_code,
    reason = "calls two IP Helper conversions with stack-owned outputs"
)]
fn interface_index_to_alias(index: u32) -> Option<String> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: luid 是完整可写输出；API 不保留指针。
    if unsafe { ConvertInterfaceIndexToLuid(index, &raw mut luid) } != ERROR_SUCCESS {
        return None;
    }
    // IF_MAX_STRING_SIZE + 1 个 UTF-16 单元，含结尾 NUL。
    let mut alias = [0u16; 257];
    // SAFETY: luid 已初始化；alias 缓冲区长度如实传入，API 写入 NUL 结尾的 UTF-16。
    if unsafe { ConvertInterfaceLuidToAlias(&raw const luid, alias.as_mut_ptr(), alias.len()) }
        != ERROR_SUCCESS
    {
        return None;
    }
    let len = alias.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&alias[..len]).ok()
}

#[allow(
    unsafe_code,
    reason = "converts a live Windows interface alias to its stable index before subscribing"
)]
fn interface_alias_to_index(alias: &str) -> Result<u32, String> {
    let alias = alias.trim();
    if alias.is_empty() {
        return Err("TUN 接口别名为空".to_owned());
    }
    let wide: Vec<u16> = alias.encode_utf16().chain(std::iter::once(0)).collect();
    let mut luid = NET_LUID_LH::default();
    // SAFETY: wide 是 NUL 结尾、在同步调用期间稳定的 UTF-16；luid 是完整可写输出。
    let result = unsafe { ConvertInterfaceAliasToLuid(wide.as_ptr(), &raw mut luid) };
    if result != ERROR_SUCCESS {
        return Err(format!(
            "无法解析 TUN 接口 `{alias}`（win32={result}）：{}",
            std::io::Error::from_raw_os_error(result as i32)
        ));
    }
    let mut index = 0u32;
    // SAFETY: luid 已由上一步初始化，index 是完整可写输出；API 不保留指针。
    let result = unsafe { ConvertInterfaceLuidToIndex(&raw const luid, &raw mut index) };
    if result != ERROR_SUCCESS {
        return Err(format!(
            "无法取得 TUN 接口 `{alias}` 的索引（win32={result}）：{}",
            std::io::Error::from_raw_os_error(result as i32)
        ));
    }
    if index == 0 {
        return Err(format!("TUN 接口 `{alias}` 返回了无效索引 0"));
    }
    Ok(index)
}

/// 订阅 IPv4/IPv6 接口、单播地址与路由变化，返回 RAII guard 与事件接收端。
#[allow(
    unsafe_code,
    reason = "registers typed callbacks and owns their notification HANDLEs"
)]
pub(crate) fn subscribe(
    ignored_interface_alias: Option<&str>,
    ignored: Arc<crate::runtime::proxy::ManagedTunAliases>,
) -> Result<(NetworkChangeSubscription, Receiver<()>), String> {
    let (sender, receiver) = mpsc::channel(1);
    if let Some(alias) = ignored_interface_alias {
        ignored.remember_index(interface_alias_to_index(alias)?);
    }
    let context = Box::new(CallbackContext {
        sender,
        pending: Mutex::new(PendingNetworkChanges::default()),
        ignored,
    });
    let context_ptr = (&*context as *const CallbackContext).cast::<c_void>();
    let mut subscription = NetworkChangeSubscription {
        handles: Vec::with_capacity(3),
        context: Some(context),
    };
    // SAFETY: 各回调与 Win32 ABI 一致，Box 地址稳定。逐项登记，后续失败由 Drop
    // 统一注销已成功的订阅。initialNotification=false 避免启动时发出恢复通知。
    unsafe {
        subscription.register("NotifyIpInterfaceChange", |handle| {
            NotifyIpInterfaceChange(AF_UNSPEC, Some(interface_changed), context_ptr, 0, handle)
        })?;
        subscription.register("NotifyRouteChange2", |handle| {
            NotifyRouteChange2(AF_UNSPEC, Some(route_changed), context_ptr, 0, handle)
        })?;
        subscription.register("NotifyUnicastIpAddressChange", |handle| {
            NotifyUnicastIpAddressChange(AF_UNSPEC, Some(address_changed), context_ptr, 0, handle)
        })?;
    }
    Ok((subscription, receiver))
}

#[cfg(test)]
mod tests;
