//! 平台网络事件的解析与归一（macOS/Linux `route -n monitor` 文本、Linux `ip monitor` label、
//! Windows IP Helper row → `RoutePrefix` / `NetworkChangeImpact`），以及运行期绑定计划的数据模型。
//!
//! 只装**数据模型与纯解析**。真正去问操作系统的那些（`plan_runtime_bindings` 的 tokio 并发探测、
//! `query_route_interface` 的 wintun / `ip route` 调用）留在 `app`，它们吃 tokio 与平台 helper。
#![forbid(unsafe_code)]

pub mod binding_plan;
pub mod network_change;
pub mod route_prefix;

pub use binding_plan::RuntimeBindingPlan;
pub use network_change::{
    debounced_network_change, monitor_line_impact, route_replan_needed, MacRouteMonitorParser,
    NetworkChangeImpact, NetworkMonitorUpdate,
};
pub use route_prefix::RoutePrefix;
