//! IPv4/IPv6 CIDR 算术（解析、相交、包含和差集与上游 `shared/ip.ts` 语义一致）。
//!
//! v4 用 u32，v6 用 u128（Rust 原生替代 JS BigInt）。差集按地址区间计算。
//! 供 tun-route-exclude（Windows bypassLAN carve）+ route-builder（mesh 重叠检测）共用。

#![forbid(unsafe_code)]

use crate::user_config::ip::is_ipv4;
use std::net::{Ipv4Addr, Ipv6Addr};

/// 诊断/归属报告的严格 CIDR 归一化入口。裸 IP 变主机段，主机位归零。
/// 与旧配置兼容 parser 分开：报告不能把含混 IPv4（如 010.0.0.1）当成确定地址。
pub fn normalize_cidr(raw: &str) -> Option<String> {
    let text = raw.trim();
    let (address, prefix) = match text.split_once('/') {
        Some((address, prefix)) if !prefix.is_empty() && !prefix.contains('/') => {
            (address, Some(prefix.parse::<u8>().ok()?))
        }
        Some(_) => return None,
        None => (text, None),
    };
    if let Ok(ip) = address.parse::<Ipv4Addr>() {
        let bits = prefix.unwrap_or(32);
        if bits > 32 {
            return None;
        }
        let mask = if bits == 0 {
            0
        } else {
            u32::MAX << (32 - bits)
        };
        return Some(format!("{}/{}", Ipv4Addr::from(u32::from(ip) & mask), bits));
    }
    let ip = address.parse::<Ipv6Addr>().ok()?;
    let bits = prefix.unwrap_or(128);
    if bits > 128 {
        return None;
    }
    let mask = if bits == 0 {
        0
    } else {
        u128::MAX << (128 - bits)
    };
    // fmt_v6 只输出十六进制组，保证 IPv4-mapped IPv6 仍可由旧差集 parser 读取。
    Some(fmt_v6(u128::from(ip) & mask, u32::from(bits)))
}

/// IPv4 CIDR → (网络地址, 前缀)。非法 → None。无 /n 视 /32。上游 `parseIpv4Cidr`。
fn parse_ipv4_cidr(cidr: &str) -> Option<(u32, u32)> {
    let t = cidr.trim();
    let (ip_part, prefix_part) = match t.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (t, None),
    };
    if !is_ipv4(ip_part) {
        return None;
    }
    let prefix = match prefix_part {
        None => 32,
        Some(p) => p.parse::<u32>().ok().filter(|&n| n <= 32)?,
    };
    let o: Vec<u32> = ip_part
        .split('.')
        .map(|s| s.parse::<u32>().unwrap_or(999))
        .collect();
    if o.iter().any(|&x| x > 255) {
        return None;
    }
    let ip_int = (o[0] << 24) | (o[1] << 16) | (o[2] << 8) | o[3];
    let mask = if prefix == 0 {
        0
    } else {
        0xFFFFFFFFu32 << (32 - prefix)
    };
    Some((ip_int & mask, prefix))
}

/// 两 IPv4 CIDR 是否相交（按较短前缀比对）。上游 `ipv4CidrsOverlap`。
pub fn ipv4_cidrs_overlap(a: &str, b: &str) -> bool {
    let (Some(pa), Some(pb)) = (parse_ipv4_cidr(a), parse_ipv4_cidr(b)) else {
        return false;
    };
    let min_prefix = pa.1.min(pb.1);
    if min_prefix == 0 {
        return true;
    }
    let mask = 0xFFFFFFFFu32 << (32 - min_prefix);
    (pa.0 & mask) == (pb.0 & mask)
}

/// v4 contains：outer 前缀 ≤ inner 且网络地址匹配。
fn v4_contains(outer: (u32, u32), inner: (u32, u32)) -> bool {
    if outer.1 > inner.1 {
        return false;
    }
    let mask = if outer.1 == 0 {
        0
    } else {
        0xFFFFFFFFu32 << (32 - outer.1)
    };
    (inner.0 & mask) == outer.0
}

/// v4 格式化。
fn fmt_v4(net: u32, prefix: u32) -> String {
    format!(
        "{}.{}.{}.{}/{}",
        (net >> 24) & 0xFF,
        (net >> 16) & 0xFF,
        (net >> 8) & 0xFF,
        net & 0xFF,
        prefix
    )
}

/// V6_FULL = 2^128 - 1。
const V6_FULL: u128 = !0u128;

/// IPv6 字面量（含 :: 压缩）→ u128。非法 → None。上游 `ipv6ToBigInt`。
fn ipv6_to_u128(addr: &str) -> Option<u128> {
    addr.trim()
        .parse::<std::net::Ipv6Addr>()
        .ok()
        .map(u128::from)
}

/// IPv6 CIDR → (网络地址, 前缀)。上游 `parseIpv6Cidr`。
fn parse_ipv6_cidr(cidr: &str) -> Option<(u128, u32)> {
    let t = cidr.trim();
    let (ip_part, prefix_part) = match t.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (t, None),
    };
    let prefix = match prefix_part {
        None => 128,
        Some(p) => p.parse::<u32>().ok().filter(|&n| n <= 128)?,
    };
    let v = ipv6_to_u128(ip_part)?;
    let mask = if prefix == 0 {
        0
    } else {
        V6_FULL ^ ((1u128 << (128 - prefix)) - 1)
    };
    Some((v & mask, prefix))
}

/// 两 IPv6 CIDR 是否相交。上游 `ipv6CidrsOverlap`。
pub fn ipv6_cidrs_overlap(a: &str, b: &str) -> bool {
    let (Some(pa), Some(pb)) = (parse_ipv6_cidr(a), parse_ipv6_cidr(b)) else {
        return false;
    };
    let min_prefix = pa.1.min(pb.1);
    if min_prefix == 0 {
        return true;
    }
    let mask = V6_FULL ^ ((1u128 << (128 - min_prefix)) - 1);
    (pa.0 & mask) == (pb.0 & mask)
}

/// 两 CIDR 是否相交（族自动分派，跨族 false）。上游 `cidrsOverlap`。
pub fn cidrs_overlap(a: &str, b: &str) -> bool {
    ipv4_cidrs_overlap(a, b) || ipv6_cidrs_overlap(a, b)
}

/// target 是否与候选集任一相交。上游 `cidrOverlapsAny`。
pub fn cidr_overlaps_any(target: &str, candidates: &[String]) -> bool {
    candidates.iter().any(|c| cidrs_overlap(target, c))
}

/// outer 是否包含 inner（方向性）。上游 `cidrContains`。
pub fn cidr_contains(outer: &str, inner: &str) -> bool {
    if let (Some(o4), Some(i4)) = (parse_ipv4_cidr(outer), parse_ipv4_cidr(inner)) {
        return v4_contains(o4, i4);
    }
    if let (Some(o6), Some(i6)) = (parse_ipv6_cidr(outer), parse_ipv6_cidr(inner)) {
        return v6_contains(o6, i6);
    }
    false
}

fn v6_contains(outer: (u128, u32), inner: (u128, u32)) -> bool {
    if outer.1 > inner.1 {
        return false;
    }
    let mask = if outer.1 == 0 {
        0
    } else {
        V6_FULL ^ ((1u128 << (128 - outer.1)) - 1)
    };
    (inner.0 & mask) == outer.0
}

fn fmt_v6(net: u128, prefix: u32) -> String {
    let groups: Vec<String> = (0..8)
        .rev()
        .map(|i| format!("{:x}", (net >> (i * 16)) & 0xFFFF))
        .collect();
    // 压缩最长连续 0 段（≥2 才压，RFC5952）。
    let mut best_start = None;
    let mut best_len = 0;
    let mut cur_start = None;
    let mut cur_len = 0;
    for (i, g) in groups.iter().enumerate() {
        if g == "0" {
            if cur_start.is_none() {
                cur_start = Some(i);
            }
            cur_len += 1;
            if cur_len > best_len {
                best_len = cur_len;
                best_start = cur_start;
            }
        } else {
            cur_start = None;
            cur_len = 0;
        }
    }
    let addr = if best_len < 2 {
        groups.join(":")
    } else {
        let bs = best_start.unwrap();
        format!(
            "{}::{}",
            groups[..bs].join(":"),
            groups[bs + best_len..].join(":")
        )
    };
    format!("{addr}/{prefix}")
}

// v4 地址占低 32 位，高 96 位固定为零。两族的排除区间仍分别计算。
const V4_PREFIX_OFFSET: u32 = u128::BITS - u32::BITS;

fn range_end(net: u128, prefix: u32) -> u128 {
    net | u128::MAX.checked_shr(prefix).unwrap_or(0)
}

fn merge_carves(carves: impl Iterator<Item = (u128, u32)>) -> Vec<(u128, u128)> {
    let mut ranges: Vec<_> = carves
        .map(|(net, bits)| (net, range_end(net, bits)))
        .collect();
    ranges.sort_unstable();
    // dedup_by 的第一个参数是后一个元素。合并时保留并延伸 previous。
    ranges.dedup_by(|current, previous| {
        if current.0 > previous.1.saturating_add(1) {
            return false;
        }
        previous.1 = previous.1.max(current.1);
        true
    });
    ranges
}

fn emit_cidr_range(
    mut start: u128,
    end: u128,
    emit: &mut impl FnMut(u128, u32) -> Option<()>,
) -> Option<()> {
    loop {
        // Greedily take the largest aligned block that fits. A full /0 has 2^128 addresses.
        let width = (end - start).checked_add(1).map_or(u128::BITS, u128::ilog2);
        let prefix = u128::BITS - start.trailing_zeros().min(width);
        emit(start, prefix)?;
        let last = range_end(start, prefix);
        if last == end {
            return Some(());
        }
        start = last + 1;
    }
}

fn subtract_cidr(
    mut start: u128,
    prefix: u32,
    carves: &[(u128, u128)],
    mut emit: impl FnMut(u128, u32) -> Option<()>,
) -> Option<()> {
    let end = range_end(start, prefix);
    // 合并后区间末尾递增，可跳过基网之前的所有排除区间。
    let first = carves.partition_point(|&(_, last)| last < start);
    for &(carve_start, carve_end) in &carves[first..] {
        if carve_start > end {
            break;
        }
        if carve_start > start {
            emit_cidr_range(start, carve_start - 1, &mut emit)?;
        }
        if carve_end >= end {
            return Some(());
        }
        start = carve_end + 1;
    }
    emit_cidr_range(start, end, &mut emit)
}

/// CIDR 差集（族感知）：(∪base) ∖ (∪carve)。上游 `subtractCidrs`。
pub fn subtract_cidrs(base: &[String], carve: &[String]) -> Vec<String> {
    subtract_cidrs_bounded(base, carve, usize::MAX).expect("a vector cannot exceed usize::MAX")
}

/// Stop before formatting or allocating a single range beyond the caller's
/// representable route-table limit.
pub fn subtract_cidrs_bounded(
    base: &[String],
    carve: &[String],
    max: usize,
) -> Option<Vec<String>> {
    let carve_v4 = merge_carves(
        carve
            .iter()
            .filter_map(|c| parse_ipv4_cidr(c))
            .map(|(net, bits)| (u128::from(net), bits + V4_PREFIX_OFFSET)),
    );
    let carve_v6 = merge_carves(carve.iter().filter_map(|c| parse_ipv6_cidr(c)));

    let mut out = Vec::new();
    // 每个 base 单独处理，保留原顺序以及重叠基网的输出。
    for b in base {
        if let Some((net, bits)) = parse_ipv4_cidr(b) {
            subtract_cidr(
                u128::from(net),
                bits + V4_PREFIX_OFFSET,
                &carve_v4,
                |net, bits| {
                    (out.len() < max).then(|| out.push(fmt_v4(net as u32, bits - V4_PREFIX_OFFSET)))
                },
            )?;
        } else if let Some((net, bits)) = parse_ipv6_cidr(b) {
            subtract_cidr(net, bits, &carve_v6, |net, bits| {
                (out.len() < max).then(|| out.push(fmt_v6(net, bits)))
            })?;
        } else {
            if out.len() == max {
                return None;
            }
            out.push(b.clone()); // 无法解析原样保留
        }
    }
    Some(out)
}

/// 按"与 ranges 任一相交"分两组。上游 `partitionCidrsByOverlap`。
pub fn partition_cidrs_by_overlap(
    cidrs: &[String],
    ranges: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut overlapping = Vec::new();
    let mut disjoint = Vec::new();
    for c in cidrs {
        if !ranges.is_empty() && cidr_overlaps_any(c, ranges) {
            overlapping.push(c.clone());
        } else {
            disjoint.push(c.clone());
        }
    }
    (overlapping, disjoint)
}

#[cfg(test)]
mod tests;
