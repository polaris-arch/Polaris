/**
 * 首页流量图的**采样与成曲线**，纯函数。
 *
 * 规格：`~/docs/polaris/design/mobile-kit/component-specs/traffic-chart.md`「Sampling contract」
 * + `mobile-kit/data-contract.json#cards.traffic-chart.samplingContract`（2026-09-02 定案）。
 *
 * # 一条规则同时产出曲线点与它上面那个数
 *
 * **按实测间隔差分上下行累计字节，时间轴显示最近 60 秒。**
 * 曲线上的点与卡片上印的当前速率是**同一个值**，故两者结构上不可能互相矛盾 ——
 * 这正是把采样写成一条规则而不是两条的理由。
 *
 * 三件被这条规则一并settle 的事（原文在 spec，此处只记结论与后果）：
 *  · 速率用相邻图表采样的累计值和实测间隔计算，和时间轴的窗口一致。
 *  · 原生 Status 流约每秒一帧。按原生单调采样时间合并过密的采样，
 *    WebView 收帧时间只用于显示观察时间。
 *  · **绝不读 sing-box 的 `Status.uplink` / `downlink`**：那不是速率（订阅循环往里写的是每 tick 的
 *    字节增量，首帧恒零，server 的 tick 间隔不在线上）。
 *
 * # 计数器归零 = 新的一条生命线，不是负速率
 *
 * `totalUpload` / `totalDownload` 只在**一条核生命线内**单调（`contracts/types/runtime.ts:320` 的
 * 头注写死了这件事）。停核 / 换节点重启核之后它们从 0 重来，此时首个差分**不是速率**。
 * 处置是**丢掉它并重启缓冲**，不是画一根负的或一根冲天的尖峰 —— 后两者都是在断言一件没发生的事。
 */

import type { IosTrafficHistoryUpdate, TrafficStats } from '@/contracts/types';

/** 一个采样点：两条序列各一个 bytes/s。 */
export interface RateSample {
  /** Native monotonic observation time for rate and axis spacing. */
  readonly at?: number;
  /** Wall time captured at arrival, for the observation label. */
  readonly observedAt?: number;
  readonly breakBefore?: boolean;
  readonly up: number;
  readonly down: number;
}

/** 时间轴窗口秒数，也是常规状态流的点数上限。 */
export const TRAFFIC_WINDOW = 60;

/** 原生 Status 流的请求周期。 */
export const TRAFFIC_INTERVAL_MS = 1000;
const TRAFFIC_MIN_SAMPLE_INTERVAL_MS = TRAFFIC_INTERVAL_MS * 0.75;
export const TRAFFIC_MAX_SAMPLE_INTERVAL_MS = TRAFFIC_INTERVAL_MS * 2;
// An iOS provider window can include both endpoints and samples less than a second apart.
const IOS_TRAFFIC_SAMPLE_LIMIT = Math.floor(TRAFFIC_WINDOW * 1000 / TRAFFIC_MIN_SAMPLE_INTERVAL_MS) + 1;

/**
 * `baseline` 保留上一次用于差分的累计值。缺帧后暂不再用它的时间，
 * 但下一帧仍可据它识别计数器归零。
 */
export interface TrafficBuffer {
  /** 按采样时间排序，最新在尾。 */
  readonly samples: readonly RateSample[];
  readonly baseline: {
    readonly up: number;
    readonly down: number;
    readonly at: number | null;
    readonly breakBefore?: boolean;
  } | null;
  readonly generation?: number;
  readonly iosMeasurementEpoch?: string;
  readonly lastSeenAt?: number;
  readonly iosSource?: {
    readonly epoch: string;
    readonly nowMonotonicMs: number;
    readonly lastSequence?: number;
  };
}

export const EMPTY_TRAFFIC_BUFFER: TrafficBuffer = { samples: [], baseline: null };

export function pushTrafficStats(
  buf: TrafficBuffer,
  stats: TrafficStats,
  receivedAt: number,
  resume = false,
): TrafficBuffer {
  const sample = stats.trafficSample;
  if (sample === null) return EMPTY_TRAFFIC_BUFFER;
  if (sample === undefined) {
    const base = buf.baseline;
    return base === null || base.at === null ? buf : { ...buf, baseline: { ...base, at: null } };
  }
  const { generation, monotonicMs, reprime } = sample;
  const iosMeasurementEpoch = stats.iosMeasurementEpoch;
  const sameEpoch = iosMeasurementEpoch === buf.iosMeasurementEpoch;
  if (sameEpoch && buf.generation !== undefined && generation < buf.generation) return buf;
  const current = sameEpoch && generation === buf.generation ? buf : {
    ...EMPTY_TRAFFIC_BUFFER, generation,
    ...(iosMeasurementEpoch !== undefined ? { iosMeasurementEpoch } : {}),
  };
  if (current.lastSeenAt !== undefined &&
      (monotonicMs < current.lastSeenAt || (monotonicMs === current.lastSeenAt && (resume || !reprime)))) {
    return current;
  }
  return pushTotals(
    { ...current, lastSeenAt: monotonicMs },
    stats.totalUpload, stats.totalDownload, monotonicMs, receivedAt, resume || reprime,
  );
}

/** Recover and extend the same provider window without using WebView delivery time. */
export function pushIosTrafficHistory(buf: TrafficBuffer, update: IosTrafficHistoryUpdate): TrafficBuffer {
  const { iosMeasurementEpoch, trafficHistory: history } = update;
  const { generation, sourceEpoch, nowMonotonicMs, samples } = history;
  if (!Number.isSafeInteger(nowMonotonicMs) || nowMonotonicMs < 0) return buf;
  const sameMeasurement = iosMeasurementEpoch === buf.iosMeasurementEpoch;
  if (sameMeasurement && buf.generation !== undefined && generation < buf.generation) return buf;
  // A verified provider source owns the cumulative totals across host attachment changes.
  const source = buf.iosSource;
  const sameSource = source?.epoch === sourceEpoch;
  if (source && (nowMonotonicMs < source.nowMonotonicMs ||
      (!sameSource && nowMonotonicMs === source.nowMonotonicMs))) return buf;
  let next = sameSource && sameMeasurement && generation === buf.generation
    ? buf : { ...(sameSource ? buf : EMPTY_TRAFFIC_BUFFER), generation, iosMeasurementEpoch };
  let lastSequence = sameSource ? source.lastSequence : undefined;
  for (const sample of samples) {
    const { sequence, monotonicMs, observedAtMs, totalUpload, totalDownload, reprime } = sample;
    if (monotonicMs > nowMonotonicMs ||
        (lastSequence !== undefined && sequence <= lastSequence) ||
        (next.lastSeenAt !== undefined && monotonicMs <= next.lastSeenAt)) continue;
    const gap = (lastSequence !== undefined && sequence !== lastSequence + 1) ||
      (next.lastSeenAt !== undefined && monotonicMs - next.lastSeenAt > TRAFFIC_MAX_SAMPLE_INTERVAL_MS);
    next = pushTotals(
      { ...next, lastSeenAt: monotonicMs }, totalUpload, totalDownload, monotonicMs, observedAtMs, reprime || gap,
      IOS_TRAFFIC_SAMPLE_LIMIT,
    );
    lastSequence = sequence;
  }
  if (sameSource && next === buf && nowMonotonicMs === source.nowMonotonicMs) return buf;
  return {
    ...next,
    samples: withinWindow(next.samples, nowMonotonicMs),
    iosSource: { epoch: sourceEpoch, nowMonotonicMs, lastSequence },
  };
}

/**
 * 吃一帧累计值，返回新缓冲。
 *
 *  1. 无基线 ⇒ 只记基线，不出点（第一帧没有可差分的对象）。
 *  2. 累计值**变小** ⇒ 核重启了。清空样本 + 换基线，**不出点**（那个差分不是速率）。
 *  3. 缺帧或同一内核重订 ⇒ 换基线，保留窗口内的历史，在下一点前断开曲线。
 *  4. 距基线短于最小采样间隔 ⇒ 留待下一帧计算累计增量。
 *  5. 达到采样间隔 ⇒ 出一个点，速率 = 增量 ÷ 实测 Δt。
 */
export function pushTotals(
  buf: TrafficBuffer,
  totalUp: number,
  totalDown: number,
  atMs: number,
  observedAt?: number,
  reprime = false,
  sampleLimit = TRAFFIC_WINDOW,
): TrafficBuffer {
  const base = buf.baseline;
  const baseline = { up: totalUp, down: totalDown, at: atMs };
  if (base === null) {
    return { ...buf, baseline };
  }
  // 计数器归零：新生命线。样本一并清掉 —— 留着会把两条生命线的速率画进同一根曲线。
  if (totalUp < base.up || totalDown < base.down) {
    return { ...buf, samples: [], baseline };
  }
  if (base.at === null || reprime) {
    return {
      ...buf,
      samples: withinWindow(buf.samples, atMs),
      baseline: { ...baseline, breakBefore: true },
    };
  }
  const dt = atMs - base.at;
  if (dt < TRAFFIC_MIN_SAMPLE_INTERVAL_MS) return buf;
  const perSec = 1000 / dt;
  const next = [
    ...buf.samples,
    {
      at: atMs, observedAt, up: (totalUp - base.up) * perSec, down: (totalDown - base.down) * perSec,
      ...(base.breakBefore ? { breakBefore: true } : {}),
    },
  ];
  return {
    ...buf,
    samples: withinWindow(next, atMs).slice(-sampleLimit),
    baseline,
  };
}

function withinWindow(samples: readonly RateSample[], atMs: number): RateSample[] {
  return samples.filter(sample => sample.at !== undefined && sample.at >= atMs - TRAFFIC_WINDOW * 1000);
}

/**
 * Y 轴刻度上限。
 *
 * 取两条序列的峰值向上取到一个「读得出来」的整数档，并给一个下限 ——
 * 全零窗口若让上限也为 0，除零会让整条曲线变成 NaN 路径（SVG 里表现为**整条线消失**，
 * 而不是一条贴底的直线，那是最容易被读成「图坏了」的失效形态）。
 */
export function scaleMax(samples: readonly RateSample[]): number {
  let peak = 0;
  for (const s of samples) {
    if (s.up > peak) peak = s.up;
    if (s.down > peak) peak = s.down;
  }
  if (peak <= 0) return 1024; // 1 KiB/s 的空窗底座
  // 取 1/2/5 × 10^n 档：刻度只印上限与 0 两个数，档位读起来必须是整的。
  const mag = 10 ** Math.floor(Math.log10(peak));
  for (const step of [1, 2, 5, 10]) {
    if (peak <= mag * step) return mag * step;
  }
  return mag * 10;
}

/**
 * 采样点 → 平滑曲线的 SVG path（Catmull-Rom 转三次贝塞尔）。
 *
 * spec「Curve rendering」：原始点直线相连会在每个采样处留下肉眼可见的硬角，读作噪声而不是速率。
 * 平滑之后**必须夹取**：Catmull-Rom 的控制点会冲出原始极值，不夹取就会在 0 附近把曲线推到负值
 * （视觉上是穿到轴下面去），或在峰值处顶穿刻度上限。
 *
 * 点数 < 2 时返回空串 —— 一个点不成曲线，调用方据此渲染「无样本」态而不是画一个孤立的点。
 */
export function splinePath(
  values: readonly number[],
  width: number,
  height: number,
  max: number,
  positions?: readonly number[],
): string {
  const n = values.length;
  if (n < 2 || max <= 0) return '';
  const x = (i: number): number => positions?.[i] ?? (i / (n - 1)) * width;
  // 值域翻转：SVG 的 y 向下。夹取在**取点时**做一次，控制点再夹一次。
  const clampY = (v: number): number => Math.min(height, Math.max(0, height - (v / max) * height));
  const y = (i: number): number => clampY(values[Math.min(n - 1, Math.max(0, i))]);
  let d = `M ${x(0).toFixed(2)} ${y(0).toFixed(2)}`;
  for (let i = 0; i < n - 1; i += 1) {
    const p0 = { x: x(i - 1 < 0 ? 0 : i - 1), y: y(i - 1) };
    const p1 = { x: x(i), y: y(i) };
    const p2 = { x: x(i + 1), y: y(i + 1) };
    const p3 = { x: x(i + 2 > n - 1 ? n - 1 : i + 2), y: y(i + 2) };
    const c1x = p1.x + (p2.x - p0.x) / 6;
    const c1y = Math.min(height, Math.max(0, p1.y + (p2.y - p0.y) / 6));
    const c2x = p2.x - (p3.x - p1.x) / 6;
    const c2y = Math.min(height, Math.max(0, p2.y - (p3.y - p1.y) / 6));
    d += ` C ${c1x.toFixed(2)} ${c1y.toFixed(2)}, ${c2x.toFixed(2)} ${c2y.toFixed(2)}, ${p2.x.toFixed(2)} ${p2.y.toFixed(2)}`;
  }
  return d;
}

/** Fixed-time axis; reuse the existing clamped spline separately for each observed segment. */
export function timedTrafficPath(
  samples: readonly RateSample[], field: 'up' | 'down', width: number, height: number, max: number,
  end = samples[samples.length - 1]?.at,
): string {
  if (end === undefined || samples.length < 2 || max <= 0) return '';
  const start = end - TRAFFIC_WINDOW * 1000;
  const segments: RateSample[][] = [];
  let previous: number | undefined;
  for (const sample of samples) {
    if (sample.at === undefined || sample.at < start || sample.at > end) continue;
    if (previous === undefined || sample.breakBefore || sample.at - previous > TRAFFIC_MAX_SAMPLE_INTERVAL_MS) segments.push([]);
    segments[segments.length - 1].push(sample);
    previous = sample.at;
  }
  return segments.map(segment => splinePath(
    segment.map(sample => sample[field]), width, height, max,
    segment.map(sample => (sample.at! - start) / (TRAFFIC_WINDOW * 1000) * width),
  )).filter(Boolean).join(' ');
}

/** Right edge is the observation timestamp, never a claim of freshness. */
export function trafficObservationLabel(samples: readonly RateSample[], format: (at: number) => string): string {
  const at = samples[samples.length - 1]?.observedAt;
  return at === undefined ? '—' : format(at);
}
