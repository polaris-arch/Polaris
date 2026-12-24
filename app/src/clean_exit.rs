//! 正常退出标记（spec §2.5 Q1-b 清除时机 ④「主进程退出前清 staged」的后端半边）。
//!
//! # 为什么要有它
//!
//! Q1-b 给 staged 列了四个清除时机，④ 是「主进程退出前」。它守的是 NFR-3：不清则「关掉 App
//! 再打开，两天前的半截编辑还在」，而且会参与下一次保存的整份合成 —— 那不是「不丢编辑」，是埋雷。
//! 只有原生退出协调器能区分用户主动退出、重启以及进程意外中止。
//!
//! # 暂存编辑由下次启动时读到的退出标记决定
//!
//! 退出协调器写入持久标记，下次启动时按它决定是否清除暂存编辑：
//!
//! | 上次进程怎么结束的 | 标记 | 下次启动 |
//! |---|---|---|
//! | 正常退出（托盘「退出」/ ⌘Q / 末窗关闭 / `app.exit`） | 有 | 清 staged |
//! | **`app:restart`（U-7 第三类重启）** | **无** | **恢复 staged** |
//! | 强杀 / 断电 / 崩溃 | 无 | 恢复 staged |
//! | 关闭或重建窗口，但进程保留 | 无 | 恢复 staged |
//!
//! 方向是保守的，与 Q1-b 原文一致：宁可多恢复一次让用户看见「N 项待保存」，也不静默吞掉。
//!
//! # 标记的语义是「用户主动结束了这次使用」，**不是**「进程退出过」
//!
//! 两者的差别就是 `app:restart`。Q1-b 的「退出即清」守的是**「用户对它已无记忆」**
//! （原文：不清则「关掉 App 再打开，两天前的半截编辑还在」）。`app:restart` 是用户几秒内就回来、
//! 心智完全连续的一次重启 —— 尤其它的主要用途是 U-7 那类「改了 `hardwareAcceleration`，重启生效」。
//! 在那条路径上清掉 staged 就是「App 自己吃掉了用户的工作」，正是「为什么重启保留暂存编辑」那段要防的。
//!
//! 桌面把重启意图随同本次 Ready 提交给共享退出协调器，确保重启时保留暂存编辑。
//!
//! # 为什么是文件而不是配置里的一个键
//!
//! 塞进 `UserConfig` 会让它进 `config_generation_norm` 投影 → 影响热切/重启判定 —— 一个与内核配置
//! 毫不相干的键去动「第四类重启」的判据，是纯粹的副作用。独立标记文件与 `system-proxy.marker.json`
//! / `system-dns.marker.json` 同一范式（同一个目录、同样「存在即为真」、同样跨进程），零新依赖。
//!
//! 载荷是**空文件**：要表达的就是一个 bit，写内容只会引出「内容坏了算什么」这种没有答案的问题。

use std::path::{Path, PathBuf};

/// 标记文件名。与 `system-proxy.marker.json` / `portable.marker` 同目录同范式。
pub const CLEAN_EXIT_MARKER_FILENAME: &str = "clean-exit.marker";

fn marker_path(dir: &Path) -> PathBuf {
    dir.join(CLEAN_EXIT_MARKER_FILENAME)
}

/// 退出腿落标记（best-effort）。写不进去（目录只读 / 磁盘满）⇒ 下次启动当强杀处理 = 恢复 staged，
/// 方向安全，故失败只记日志、绝不阻断退出。
#[cfg(any(not(target_os = "ios"), test))]
pub fn mark(dir: &Path) {
    if let Err(e) = std::fs::write(marker_path(dir), b"") {
        log::warn!("写正常退出标记失败（下次启动会保守恢复暂存）：{e}");
    }
}

/// 退出腿的落标记腿：`restarting`（本次退出是 `app:restart` 发起的）为真 ⇒ **跳过**。
///
/// 判定与执行合在一处而不是让调用方 `if !restarting { mark(dir) }`：这个 `if` 就是本模块顶注释
/// 那条语义（「用户主动结束了这次使用」而非「进程退出过」）的全部实现，摆在调用方等于把它挪进一个
/// 单测够不着的位置 —— 下面 `restart_leg_does_not_leave_a_marker` 钉的正是它。
#[cfg(any(desktop, test))]
pub fn mark_unless_restarting(dir: &Path, restarting: bool) {
    if restarting {
        log::info!(
            "app:restart 发起的退出：不落正常退出标记（用户几秒内就回来，暂存的编辑要留着）"
        );
        return;
    }
    mark(dir);
}

/// **读即清**：返回「上次是正常退出」，并把标记消费掉。
///
/// 用 `remove_file` 的返回值当读取结果 —— 一次系统调用同时完成「读」与「清」，中间没有任何窗口能让
/// 两次启动读到同一个标记。分成 `exists()` + `remove_file()` 两步则不是原子的，且多一条「存在但删不掉」
/// 的分支要处理（那条分支下第二次启动会重复判成「上次正常退出」）。
///
/// 删不掉（权限 / 并发）⇒ 返 `false` = 保守恢复，而不是「清了但没清掉」。
pub fn take(dir: &Path) -> bool {
    std::fs::remove_file(marker_path(dir)).is_ok()
}

#[cfg(test)]
mod tests;
