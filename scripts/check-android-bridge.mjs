#!/usr/bin/env node
/**
 * Android 起停核桥的**跨语言契约门**：Rust 调用面 ⇄ Kotlin `@Command` / `@InvokeArg` 双向对拍。
 *
 * # 这道门守的是什么
 *
 * 主核桥把 Rust 配置字符串交给 libbox；临时测速桥会先在 Kotlin 做一次最终能力校验。
 * 本门主要守**命令面**：改个 Kotlin 方法名、少个 `@InvokeArg` 字段，两侧都编得过
 * （Rust 传的是 JSON、Kotlin 靠反射查方法），**只在真机运行到那一行时才炸**
 * （`InvalidPluginMethodException` / Jackson 反序列化异常）。本门用实际跨语言桥的两侧源码对拍，
 * 不维护映射表，并用最小命令数检查取材是否失效。
 *
 * # 断言总表
 *
 * 起停核桥（K4）：
 *
 * | # | 断言 | 抓的缺陷 |
 * |---|---|---|
 * | A1 | Rust 每个 `run_mobile_plugin_async::<_>("<cmd>", …)` / `call_with_budget::<_,_>(plugin, "<cmd>", …)` 的 `<cmd>`，在 Kotlin 里必有同名 `@Command fun` | Kotlin 侧改名/删方法 ⇒ 运行期 `InvalidPluginMethodException` |
 * | A2 | Rust 载荷结构体的 serde 字段名 ⊇ 对应 `@InvokeArg` 类的**非空**字段 | 少传必需键 ⇒ Jackson 反序列化炸 |
 * | A2b | 每个**有载荷**的 `@Command` 必须走 `invoke.parseArgs(<X>::class.java)`，不得用无类型的 `getArgs()`/`getRawArgs()` | 无类型取参 ⇒ A2 无从可查，等于在门上开个洞 |
 * | A3 | Kotlin 每个 `@Command` 都被 Rust 调到（反向） | Rust 侧断掉调用 ⇒ 门红 |
 * | A4 | Kotlin 源码树里**不得存在第二份配置真值**：任何 `.kt` 同时含 `"inbounds"` 与 `"outbounds"` 字面量即红；临时核的固定读侧校验表达式单独剔除，新增写侧字面量仍红 | `BootstrapConfig` 复活 / 有人又硬编一份 |
 * | A5 | FLOOR：命令数 ≥ 10、Kotlin 语料非空 | 正则塌了 ⇒ 空集合恒绿 |
 * | A10 | **回包**字段面：Kotlin 就地 `put("k")` 的键集 ⇄ Rust 回包类型的 serde 字段（多发/少必填都红）+ FLOOR ≥ 2 | 无载荷命令此前只被「名字」这一条守着 —— Kotlin 把回包键改个名、Rust 照旧读旧名，两侧都编得过，真机上「状态永远读不到」 |
 * | A12 | **回包元素**字段面：Kotlin 的 JSObject 工厂（函数名 ⇄ 同名 Rust 结构体，不维护映射表）的 `put(` 键集 ⇄ 该结构体 serde 字段（多发/少必填都红）+ FLOOR ≥ 1 | A10 只看回包顶层。回包里装数组时，元素的键在别处造 —— 改名两侧都编得过、A1/A3/A10 全绿，真机上「那一列整列是空的」 |
 * | A13 | **不经桥的起核**有配置来源：`startKernel` 交给内核的是「桥配置 ?: SystemStart.load(…)」；读的路径两段与 Rust 落盘逐字对拍；准入摘要住 noBackupFilesDir；四个用户断开入口都撤准入，只有磁贴和小组件的点击能恢复它；开机接收器先判准入再起服务 | 系统（always-on / 开机 / 重拉）起服务时配置为 null ⇒ 自停；A1–A12 全绿 |
 * | A14 | **系统自动备份**默认关、用户可开：manifest 挂 backupAgent + fullBackupOnly + allowBackup="true"；`onFullBackup` 在开关为关/缺失时不调 super（super 恰好一处且排在闸门后）；开关住 noBackupFilesDir；缺省 = 关；插件读写的是 agent 那一份 | 不写 allowBackup ⇒ 凭据默认随 Google 云备份上传、随换机迁移带走；A1–A13 全绿 |
 * | A11 | Rust JNI ⇄ 正式 Activity ⇄ 单一命令接收者，独立 SAF 回执沿用当前窗口 | 断开系统动作、权限或文件回执，即使 Kotlin 仍能编译也转红 |
 *
 * 数据面（K5，连接列表 + 流量统计）：
 *
 * | # | 断言 | 抓的缺陷 |
 * |---|---|---|
 * | A6 | 每个 Rust `const <PREFIX>_LIBBOX_COMMAND = "CommandX"` ⇔ Kotlin `val <prefix>Stream` 的 `addCommand(Libbox.CommandX)`（双向、逐字） | **摘掉某条 `addCommand`**（或订错通道）⇒ 那条流的数据在 Android 上安静消失 |
 * | A6b | Rust `TOPIC_SOURCE` 覆盖统计引擎的 `Topic`；每个 topic 依赖的通道必须由 Kotlin 订阅 | 新需求没有对应数据源，或 Kotlin 流断开 |
 * | A7 | 已订通道对应的 `CommandClientHandler` 回调（`CommandStatus→writeStatus` / `CommandConnections→writeConnectionEvents`）必须在**那条流自己的声明块里**被 override，且方法体含 `enqueue(` | **订阅接上了、回调把数据静默扔掉** —— A6 只守订阅，守不住数据 |
 * | A8 | Kotlin 编码器 `encodeConnection` / `encodeStatus` 的顶层 `put("键")` 集合 == Rust `BridgeConnection` / `BridgeStatus` 的 serde 线上字段集 | 少发一个键 ⇒ 整条流反序列化即炸（响亮，但门更早）；多发一个 ⇒ 两侧字段面开始漂 |
 * | A9 | Rust `BridgeConnection` / `BridgeStatus` 的字段集 == 桌面 `daemon_conn_to_engine` / `daemon_status_to_engine` **映射字面量**里的键集 | 桌面加/减一个映射字段而 Android 没跟 ⇒ **同一个界面在两个平台显示不同的东西** |
 *
 * A9 是这一组里最值的一条：它把「Android 的字段语义与桌面一致」从一句承诺变成一条可执行判据，
 * 且判据取的是桌面**真正在用**的那段映射（不是类型定义 —— 类型里的字段桌面本就刻意不全映）。
 *
 * A4 是本门里**最便宜、最值**的一条：`BootstrapConfig.kt` 是 K2 留的临时最小配置，用完即删，
 * 而「删掉了」这件事此前没有任何东西守着。一条 grep 断言就把「第二份真值」这一整类挡在门外
 * ——配置的唯一来源必须是 Rust 侧 config-engine 的产出，经桥命令的 `configContent` 进来。
 * 临时测速的固定读侧校验表达式在 A4 下方精确剔除；其余字面量仍须被拦。
 *
 * # 已知盲区（写出来，不假装覆盖）
 *
 * A10 只覆盖「回包在 `@Command` 方法体里就地 `put(` 出来」的命令，例如 `checkConfig` 与
 * `systemStartStatus`。`statsPoll` / `connectionsPoll` 的帧由 `StatsBridge` 的编码器造，方法体里一个
 * `put(` 都没有 —— 那一族由 A8 逐键对拍。分流按「方法体里有没有 `put(`」做，不按命令名维护一张会烂的表；
 * 代价是「本该就地造回包却一个 put 都没写」这种形态 A10 看不见（它会先在 A1/A3 或运行期显性失败）。
 *
 * 命令名若被提成 Rust 常量（`const CMD_START: &str = "start"`），A1/A3 的正则会漏掉那一条 ——
 * 但 A5 的 FLOOR 会因为命令数掉到 3 以下而转红，故失效方式是**响亮**的，不是静默的。这是刻意
 * 接受的形态：把常量解引用也做进正则，会让门本身变成需要维护的第二份 Rust 解析器。
 *
 * 可独立运行，随现有 Android 原生资产测试检查 Rust 和 Kotlin 双方接线。
 */

import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join, sep } from 'node:path';

const SCRIPT_DIR = dirname(fileURLToPath(import.meta.url));
const ROOT = join(SCRIPT_DIR, '..');
const RUST_SRC = join(ROOT, 'app', 'src');
const KOTLIN_SRC = join(
  ROOT,
  'app',
  'mobile',
  'android',
  'app',
  'src',
  'main',
  'java'
);

const failures = [];
const fail = (msg) => failures.push(msg);

/** 判据塌了就直接死，绝不「扫到 0 条于是 0 个断言全绿」。 */
function hardFail(msg) {
  console.error(`✗ check-android-bridge: ${msg}`);
  process.exit(1);
}

/** 递归收集某后缀的文件。 */
function collect(dir, ext) {
  const out = [];
  const walk = (d) => {
    for (const entry of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, entry.name);
      if (entry.isDirectory()) walk(p);
      else if (entry.isFile() && entry.name.endsWith(ext)) out.push(p);
    }
  };
  walk(dir);
  return out.sort();
}

/**
 * 剥掉注释再取材：判据看的是**代码**。
 *
 * 本文件与两侧源码的头注里都逐字引用了 `run_mobile_plugin_async(` / `@Command` 这些形状，
 * 不剥就会红在自己的说明文字上 —— 那是真阳性的判定逻辑打在假阳性的目标上。
 *
 * 🔴 上一版只剥**整行**注释（`//` / `*` / `/*` 起头的行），**行尾注释喂得饱它**（2026-09-05 实测）：
 *
 *     pub(crate) fn f() {} // const PLUGIN_NAME: &str = "poisoned";
 *
 * 行尾注释里若有同名常量，A11 可能拿到注释中的值，因此也要剥掉。
 *
 * 故改成词法级：按字符扫，`//` / 块注释只在**不在字符串里**时才算注释。跨行状态三样都认：
 * 块注释（Rust 允许嵌套）、可跨行的普通字符串、raw string（`r#*"…"#*`）。
 * 按行剥除可能把字符串内部的内容误当注释。
 *
 * 这是 `crates/source-probe` 的 `mask_comments()` 的移植，两份的档位语义必须一致；哪天要合并，
 * 合并点是 source-probe。
 *
 * 已知上限（如实登记）：
 *  · Kotlin 的 `"""…"""` 三引号串不认（`command grep '"""'` 确认本仓 Kotlin 树今天一处都没有）；
 *  · 字符字面量与生命周期标注词法上只差一个收尾引号，判不出就当生命周期放过 —— 方向是**少剥**
 *    （那一处仍留在面上），不是误剥；
 *  · 换行守恒：被剥的字节换成空格、行数不变，报错里的行号仍然可用。
 */
function stripComments(src) {
  const out = src.split('');
  const n = src.length;
  const at = (i) => (i < n ? src.charCodeAt(i) : -1);
  const blank = (from, to) => {
    for (let k = from; k < Math.min(to, n); k += 1) if (out[k] !== '\n') out[k] = ' ';
  };
  const isIdentStart = (c) =>
    c === 0x5f || (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a) || c > 127;
  const isIdentCont = (c) => isIdentStart(c) || (c >= 0x30 && c <= 0x39);
  /** 开引号之后的 `from` 起，普通字符串的结束偏移；未闭合则到文件尾。 */
  const normalStringEnd = (from) => {
    let j = from;
    while (j < n) {
      if (at(j) === 0x5c) {
        j += 2;
        continue;
      }
      if (at(j) === 0x22) return j + 1;
      j += 1;
    }
    return n;
  };
  /** `r` / `b` / `br` 前缀起的 raw string 结束偏移；不是 raw string 则 null。 */
  const rawStringEnd = (start) => {
    let j = start;
    while (j < n && isIdentCont(at(j))) j += 1;
    let hashes = 0;
    while (at(j) === 0x23) {
      hashes += 1;
      j += 1;
    }
    if (at(j) !== 0x22) return null;
    j += 1;
    const close = `"${'#'.repeat(hashes)}`;
    const found = src.indexOf(close, j);
    return found < 0 ? n : found + close.length;
  };
  /** `'` 起的字符字面量结束偏移；判不出（多半是生命周期）则 null。 */
  const charLiteralEnd = (start) => {
    let j = start + 1;
    if (at(j) === 0x5c) {
      j += 1;
      while (j < n && at(j) !== 0x27) {
        if (j - start > 12) return null;
        j += 1;
      }
      return j < n ? j + 1 : null;
    }
    if (j < n && at(j) !== 0x27 && at(j + 1) === 0x27) return j + 2;
    return null;
  };

  let i = 0;
  while (i < n) {
    if (at(i) === 0x2f && at(i + 1) === 0x2f) {
      let end = i;
      while (end < n && at(end) !== 0x0a) end += 1;
      blank(i, end);
      i = end;
      continue;
    }
    if (at(i) === 0x2f && at(i + 1) === 0x2a) {
      let depth = 1;
      let j = i + 2;
      while (j < n && depth > 0) {
        if (at(j) === 0x2f && at(j + 1) === 0x2a) {
          depth += 1;
          j += 2;
        } else if (at(j) === 0x2a && at(j + 1) === 0x2f) {
          depth -= 1;
          j += 2;
        } else j += 1;
      }
      blank(i, j);
      i = j;
      continue;
    }
    // 标识符整体消费：`r` / `b` / `br` 只有作为**独立**标识符时才是字面量前缀，
    // 逐字符扫会把 `foo_r"…"` 里的 `r"` 读成 raw string 起点、从此整段偏移错位。
    if (isIdentStart(at(i))) {
      let j = i;
      while (j < n && isIdentCont(at(j))) j += 1;
      const ident = src.slice(i, j);
      if (ident === 'r' || ident === 'b' || ident === 'br') {
        const raw = rawStringEnd(i);
        if (raw !== null) {
          i = raw;
          continue;
        }
        if ((ident === 'b' || ident === 'br') && at(j) === 0x22) {
          i = normalStringEnd(j + 1);
          continue;
        }
        if (ident === 'b' && at(j) === 0x27) {
          const end = charLiteralEnd(j);
          if (end !== null) {
            i = end;
            continue;
          }
        }
      }
      i = j;
      continue;
    }
    if (at(i) === 0x22) {
      i = normalStringEnd(i + 1);
      continue;
    }
    if (at(i) === 0x27) {
      const end = charLiteralEnd(i);
      if (end !== null) {
        i = end;
        continue;
      }
    }
    i += 1;
  }
  return out.join('');
}

/** snake_case → lowerCamelCase（对齐 serde 的 `rename_all = "camelCase"`）。 */
function camel(name) {
  const parts = name.split('_').filter(Boolean);
  if (parts.length === 0) return '';
  return (
    parts[0] +
    parts
      .slice(1)
      .map((p) => p.charAt(0).toUpperCase() + p.slice(1))
      .join('')
  );
}

// ════════════════════════════════════════════════════════════════════════════
// Rust 侧：调用面 + 载荷结构体
// ════════════════════════════════════════════════════════════════════════════

if (!existsSync(RUST_SRC)) hardFail(`Rust 源码树不存在：${RUST_SRC}`);
const rustFiles = collect(RUST_SRC, '.rs').filter(
  // 生产调用面才是真值；`tests/` 里的调用是别的东西（今天为空，写在这里是为了让射程显式）。
  (f) => !f.includes(`${sep}tests${sep}`)
);
if (rustFiles.length < 50) {
  hardFail(`Rust 语料只有 ${rustFiles.length} 个文件 —— 收集器失效，本门在裸奔`);
}

/** `{ command, payloadType, responseType, file }`。`null` 表示「无」/「不是具名裸结构体」。 */
const rustCalls = [];
/** 载荷结构体：名字 → { wireFields: string[], file } */
const rustStructs = new Map();

for (const file of rustFiles) {
  const src = stripComments(readFileSync(file, 'utf8'));

  // 原生 Android 命令可直接调用，也可经 call_with_budget。带时限的路径由分离任务保留
  // 请求身份，等待对应的 Activity 回执。两种写法的第一个类型实参都是回包类型（A10）。
  for (const re of [
    /run_mobile_plugin_async::<(?<resp>[^>]*)>\(\s*"(?<cmd>[A-Za-z0-9_]+)"\s*,\s*(?<payload>[A-Za-z_][A-Za-z0-9_]*)?/g,
    /call_with_budget::<(?<resp>[^,>]*)\s*,[^>]*>\(\s*[A-Za-z_][A-Za-z0-9_]*\s*,\s*"(?<cmd>[A-Za-z0-9_]+)"\s*,\s*(?<payload>[A-Za-z_][A-Za-z0-9_]*)?/g,
  ]) {
    for (const m of src.matchAll(re)) {
      const g = m.groups;
      rustCalls.push({
        command: g.cmd,
        // 紧跟命令名的那个标识符（载荷结构体名）。`()` 空载荷时匹配不到 ⇒ null。
        payloadType: g.payload ?? null,
        // 回包类型。`()` / `Batch<X>` 这类不是**具名的裸结构体**，A10 对它们不适用 ⇒ null。
        responseType: /^[A-Za-z_][A-Za-z0-9_]*$/.test(g.resp.trim()) ? g.resp.trim() : null,
        file,
      });
    }
  }

  // 载荷结构体：`#[serde(rename_all = "camelCase")]` + `struct X { a: T, b: T }`。
  // 🔴 `(?:pub…)?` 不是顺手加的：`#[serde(rename_all = "camelCase")]` 与 `struct` 之间只要隔着
  // 一个可见性修饰符（`pub` / `pub(crate)`），旧正则就匹配不到 `attr` 组 ⇒ **camelCase 静默失效**
  // ⇒ A10/A12 拿 snake_case 的字段面去比 Kotlin 的驼峰键，两边逐条对不上。
  // 失效方向是假红（吵，能查），但它逼着后人把判据改宽，那才是真代价。
  // 模块内的载荷/回包类型今天都写在函数体里（无 `pub`），跨模块用的（`InstalledApp`）必须带
  // `pub(crate)` —— 后者正是这一改要接住的形态。
  for (const m of src.matchAll(
    /(#\[serde\((?<attr>[^)]*)\)\]\s*)?(?:pub\s*(?:\([^)]*\)\s*)?)?struct\s+(?<name>[A-Za-z_][A-Za-z0-9_]*)(?:<[^>]*>)?\s*\{(?<body>[^}]*)\}/g
  )) {
    const { attr, name, body } = m.groups;
    const camelCase = (attr ?? '').includes('camelCase');
    // 第二个捕获组是字段类型（到行尾/逗号为止）——A10 用它区分「必填」与「可空」：
    // `Option<T>` 收不到也不炸，非 `Option` 收不到就是真机上的反序列化错误。
    const decls = [...body.matchAll(/(?:^|\n)\s*(?:pub\s+)?([a-z_][a-z0-9_]*)\s*:([^,\n]*)/g)];
    const fields = decls.map((f) => f[1]);
    if (fields.length === 0) continue;
    const wire = (f) => (camelCase ? camel(f) : f);
    rustStructs.set(name, {
      fields,
      wireFields: fields.map(wire),
      requiredWireFields: decls
        .filter(([, , type]) => !/^\s*Option\s*</.test(type))
        .map(([, f]) => wire(f)),
      file,
    });
  }
}

// ════════════════════════════════════════════════════════════════════════════
// Kotlin 侧：`@Command` / `@InvokeArg`
// ════════════════════════════════════════════════════════════════════════════

if (!existsSync(KOTLIN_SRC)) hardFail(`Kotlin 源码树不存在：${KOTLIN_SRC}`);
const kotlinFiles = collect(KOTLIN_SRC, '.kt');
if (kotlinFiles.length < 5) {
  hardFail(`Kotlin 语料只有 ${kotlinFiles.length} 个文件 —— 收集器失效，本门在裸奔`);
}

/** 命令名 → { body, file } */
const kotlinCommands = new Map();
/** `@InvokeArg` 类名 → { requiredFields: string[], file } */
const kotlinArgClasses = new Map();

// This file validates a Rust-generated temporary config before constructing
// libbox. Only these three exact read expressions are exempt from A4; any
// additional `"inbounds"` or `"outbounds"` literal in that file still fails.
const transientValidator = join(KOTLIN_SRC, 'com', 'polaris2', 'app', 'vpn', 'TransientSpeedtestHost.kt');
const transientReadExpressions = [
  'root.getJSONArray("inbounds")',
  'root.optJSONArray("outbounds")',
  'root.has("outbounds")',
];

for (const file of kotlinFiles) {
  const raw = readFileSync(file, 'utf8');
  const src = stripComments(raw);

  // A4：第二份配置真值。判据取**原文**（含注释）：一份被注释掉的整配置同样是「留在树里的第二份
  // 真值」，下一个人取消注释就复活了。
  let configSource = raw;
  if (file === transientValidator) {
    for (const expression of transientReadExpressions) {
      if (!configSource.includes(expression)) fail(`A4 临时核校验读侧表达式消失：${expression}`);
      configSource = configSource.replace(expression, '');
    }
    if (configSource.includes('"inbounds"') || configSource.includes('"outbounds"')) {
      fail(`A4 ${file.slice(ROOT.length + 1)}：临时核校验之外出现了配置字段字面量`);
    }
  }
  if (configSource.includes('"inbounds"') && configSource.includes('"outbounds"')) {
    fail(
      `A4 ${file.slice(ROOT.length + 1)}：Kotlin 树里出现了第二份配置真值（同时含 "inbounds" 与 ` +
        `"outbounds" 字面量）。配置的唯一来源必须是 Rust 侧 config-engine 的产出，经桥命令的 ` +
        `configContent 进来 —— 硬编一份在这里，诊断包里那份与内核实际吃的那份就会漂。`
    );
  }

  // `@Command fun name(invoke: Invoke) { … }`：从 `fun` 名字往后按大括号配平取方法体。
  for (const m of src.matchAll(/@Command\s+fun\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(/g)) {
    const name = m[1];
    const open = src.indexOf('{', m.index + m[0].length);
    let body = '';
    if (open >= 0) {
      let depth = 0;
      for (let i = open; i < src.length; i += 1) {
        if (src[i] === '{') depth += 1;
        else if (src[i] === '}') {
          depth -= 1;
          if (depth === 0) {
            body = src.slice(open, i + 1);
            break;
          }
        }
      }
    }
    kotlinCommands.set(name, { body, file });
  }

  // `@InvokeArg class X { lateinit var a: String; var b: Int }`
  for (const m of src.matchAll(
    /@InvokeArg\s+(?:internal\s+|public\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{([^}]*)\}/g
  )) {
    const [, name, body] = m;
    const required = [...body.matchAll(/(?:lateinit\s+)?va[lr]\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^\n=]+)/g)]
      // 可空（`String?`）与带默认值的字段不是「必需键」：Jackson 收不到它们也不会炸。
      .filter(([, , type]) => !type.trim().endsWith('?'))
      .map(([, field]) => field);
    kotlinArgClasses.set(name, { requiredFields: required, file });
  }
}

// ════════════════════════════════════════════════════════════════════════════
// A5 FLOOR：判据自己塌掉时转红，而不是空跑绿
// ════════════════════════════════════════════════════════════════════════════

// start / stop / checkConfig / requestVpnPermission（K4 起停核与系统授权）
// + {stats,connections}×{Open,Poll,Close}（K5 数据面）
const COMMAND_FLOOR = 10;
const rustCommandNames = new Set(rustCalls.map((c) => c.command));
if (rustCommandNames.size < COMMAND_FLOOR) {
  hardFail(
    `A5 FLOOR：Rust 调用面只解析到 ${rustCommandNames.size} 个命令（下限 ${COMMAND_FLOOR}）。` +
      `要么起停核桥的某条腿被删了，要么调用写法变了（如命令名被提成常量）——两种都不许静默放行。`
  );
}
if (kotlinCommands.size < COMMAND_FLOOR) {
  hardFail(
    `A5 FLOOR：Kotlin 只解析到 ${kotlinCommands.size} 个 @Command（下限 ${COMMAND_FLOOR}）`
  );
}

// ════════════════════════════════════════════════════════════════════════════
// A1 / A2 / A2b / A3
// ════════════════════════════════════════════════════════════════════════════

for (const call of rustCalls) {
  const kt = kotlinCommands.get(call.command);
  if (!kt) {
    fail(
      `A1 ${call.file.slice(ROOT.length + 1)}：Rust 调 "${call.command}"，Kotlin 侧没有同名 ` +
        `@Command fun —— 两侧都编得过，真机运行到那一行才 InvalidPluginMethodException。` +
        `（Kotlin 现有命令：${[...kotlinCommands.keys()].join(', ') || '无'}）`
    );
    continue;
  }

  if (call.payloadType === null) continue; // 无载荷命令（`()`）：A2/A2b 不适用

  // A2b：必须用有类型的 parseArgs 取参。
  const parsed = /invoke\.parseArgs\(\s*([A-Za-z_][A-Za-z0-9_]*)::class\.java\s*\)/.exec(kt.body);
  if (/invoke\.get(Raw)?Args\(/.test(kt.body)) {
    fail(
      `A2b ${kt.file.slice(ROOT.length + 1)}：@Command ${call.command} 用了无类型的 ` +
        `invoke.getArgs()/getRawArgs() —— A2 从此无从可查，等于在门上开个洞。`
    );
  }
  if (!parsed) {
    fail(
      `A2b ${kt.file.slice(ROOT.length + 1)}：@Command ${call.command} 有载荷（Rust 传 ` +
        `${call.payloadType}）却没有 invoke.parseArgs(X::class.java)`
    );
    continue;
  }

  const argClass = kotlinArgClasses.get(parsed[1]);
  if (!argClass) {
    fail(
      `A2 ${kt.file.slice(ROOT.length + 1)}：@Command ${call.command} 解析到 ${parsed[1]}，` +
        `但树里没有对应的 @InvokeArg class`
    );
    continue;
  }
  const rustStruct = rustStructs.get(call.payloadType);
  if (!rustStruct) {
    fail(
      `A2 ${call.file.slice(ROOT.length + 1)}：Rust 载荷 ${call.payloadType} 的结构体定义没解析到 ` +
        `—— 判据塌了，不许当成「字段都对得上」`
    );
    continue;
  }
  const missing = argClass.requiredFields.filter((f) => !rustStruct.wireFields.includes(f));
  if (missing.length > 0) {
    fail(
      `A2 命令 ${call.command}：Kotlin ${parsed[1]} 的必需字段 [${missing.join(', ')}] ` +
        `不在 Rust ${call.payloadType} 的 serde 字段面 [${rustStruct.wireFields.join(', ')}] 里 ` +
        `—— 少传必需键，Jackson 在真机上反序列化即炸。`
    );
  }
}

// A3 反向：Kotlin 有、Rust 不调 ⇒ 起停核的某条腿被断掉了。
for (const [name, kt] of kotlinCommands) {
  if (!rustCommandNames.has(name)) {
    fail(
      `A3 ${kt.file.slice(ROOT.length + 1)}：@Command ${name} 没有任何 Rust 调用点 —— ` +
        `要么 Rust 侧的调用被删了（起停核的一条腿断了、且没有任何编译错误），要么它是死代码。` +
        `（Rust 现有调用：${[...rustCommandNames].join(', ') || '无'}）`
    );
  }
}

// ════════════════════════════════════════════════════════════════════════════
// A10：**回包**字段面（Kotlin 就地构造的那些命令）
//
// A1/A3 核对命令名，A2/A2b 核对入参。A10 核对回包，防止两侧仍能编译但字段不再匹配，
// 例如 Kotlin 改了 `systemStartStatus` 的可选 `phase` 键而 Rust 仍在读 `phase`。
//
// 判据取两侧源码互为真值，双向：
//   · Kotlin 发的每个键都必须在 Rust 回包类型的 serde 字段面里（多发 ⇒ 两侧字段面开始漂）；
//   · Rust 回包类型的每个**必填**（非 `Option<_>`）字段都必须被 Kotlin 发出（少发 ⇒ 反序列化即炸）。
//
// **射程写明**：只覆盖「回包在 `@Command` 方法体里就地 `put(` 出来」的命令。`statsPoll` /
// `connectionsPoll` 的帧由 `StatsBridge` 的编码器造（方法体里一个 `put(` 都没有），那一族归 A8 ——
// 故这里按「方法体里有没有 `put(`」分流，而不是按命令名维护一张会烂的表。
// ════════════════════════════════════════════════════════════════════════════

/** 集合对差（A10 与数据面 A6/A8/A9 共用，故声明在两组断言之前）。 */
const sameSet = (a, b) => a.length === b.length && a.every((x) => b.includes(x));
const missing = (want, have) => want.filter((x) => !have.includes(x));

/** 一段 Kotlin 里**全部**的 `put("键")`（不分嵌套深度）。 */
function allPutKeys(block) {
  return [...block.matchAll(/put\(\s*"([A-Za-z0-9_]+)"/g)].map((m) => m[1]);
}

let inlineResponseContracts = 0;
for (const call of rustCalls) {
  if (call.responseType === null) continue;
  const kt = kotlinCommands.get(call.command);
  if (!kt) continue; // A1 已经报过了
  const keys = [...new Set(allPutKeys(kt.body))];
  if (keys.length === 0) continue; // 回包不在方法体里造（`StatsBridge` 那一族）⇒ 归 A8
  inlineResponseContracts += 1;

  const resp = rustStructs.get(call.responseType);
  if (!resp) {
    fail(
      `A10 ${call.file.slice(ROOT.length + 1)}：命令 ${call.command} 的回包类型 ` +
        `${call.responseType} 没解析到 —— 判据塌了，不许当成「字段都对得上」`
    );
    continue;
  }
  const extra = missing(keys, resp.wireFields);
  if (extra.length > 0) {
    fail(
      `A10 命令 ${call.command}：Kotlin 发的键 [${extra.join(', ')}] 不在 Rust ${call.responseType} ` +
        `的 serde 字段面 [${resp.wireFields.join(', ')}] 里 —— Rust 侧会静默丢掉它们，` +
        `两侧的回包字段面从此各说各话（改名 Kotlin 不改 Rust 就是这个形态）。`
    );
  }
  const notSent = missing(resp.requiredWireFields, keys);
  if (notSent.length > 0) {
    fail(
      `A10 命令 ${call.command}：Rust ${call.responseType} 的必填字段 [${notSent.join(', ')}] ` +
        `在 Kotlin 的 @Command 方法体里没有对应的 put("…") —— 少发必填键，真机上反序列化即炸。` +
        `（Kotlin 现发：[${keys.join(', ') || '无'}]）`
    );
  }
}
// FLOOR 用 `fail` 而不是 `hardFail`：它照样让本门 rc=1（空集合恒绿被挡住），但**不提前退出**。
// 继续运行能保留 A1/A3 给出的具体命令名等诊断。
if (inlineResponseContracts < 2) {
  fail(
    `A10 FLOOR：只对拍到 ${inlineResponseContracts} 个「就地造回包」的命令（下限 2：checkConfig 的 ` +
      `{error}、systemStartStatus 的 {phase}）。要么命令被删了，要么 put(/turbofish 的解析 ` +
      `塌了 —— 两种都不许静默放行。`
  );
}

// ════════════════════════════════════════════════════════════════════════════
// 数据面（K5）：A6 / A6b / A7 / A8 / A9
//
// 取材面来自正式 Rust 与 Kotlin 代码：
//   · Rust  `runtime/stats/source.rs`   —— 通道声明（`*_LIBBOX_COMMAND`）、topic→通道表、桥载荷类型
//   · Kotlin `vpn/StatsBridge.kt`       —— 每条流订哪个通道、回调怎么落帧、帧怎么编码
//   · Rust  `stats-engine/subscription.rs` —— 现行订阅主题
// 唯一一张常量表是 libbox 自己的 API 事实（通道 → 回调方法名），libbox 换了那张表，Kotlin 侧
// 先编译不过。
// ════════════════════════════════════════════════════════════════════════════

/** 从 `index` 之后的第一个 `{` 起按大括号配平取块体（不含首尾大括号）。 */
function braceBlock(src, index) {
  const open = src.indexOf('{', index);
  if (open < 0) return null;
  let depth = 0;
  for (let i = open; i < src.length; i += 1) {
    if (src[i] === '{') depth += 1;
    else if (src[i] === '}') {
      depth -= 1;
      if (depth === 0) return src.slice(open + 1, i);
    }
  }
  return null;
}

/** 结构体字面量里**深度 1**的字段名（跳过 `..Default::default()` 与嵌套字面量内部）。 */
function topLevelRustFields(literalBody) {
  const segs = [];
  let depth = 0;
  let seg = '';
  for (const ch of literalBody) {
    if (ch === '{' || ch === '(' || ch === '[') depth += 1;
    else if (ch === '}' || ch === ')' || ch === ']') depth -= 1;
    if (ch === ',' && depth === 0) {
      segs.push(seg);
      seg = '';
    } else seg += ch;
  }
  segs.push(seg);
  return segs
    .map((x) => x.trim())
    .filter((x) => x && !x.startsWith('..'))
    .map((x) => (x.includes(':') ? x.slice(0, x.indexOf(':')) : x).trim())
    .filter((x) => /^[a-z_][a-z0-9_]*$/.test(x));
}

/** Kotlin 编码器里**大括号深度 0**的 `put("键")`（嵌套 `apply { … }` 里的不算顶层键）。 */
function topLevelPutKeys(block) {
  const keys = [];
  let depth = 0;
  const re = /\{|\}|put\(\s*"([A-Za-z0-9_]+)"/g;
  let m;
  while ((m = re.exec(block)) !== null) {
    if (m[0] === '{') depth += 1;
    else if (m[0] === '}') depth -= 1;
    else if (depth === 0) keys.push(m[1]);
  }
  return keys;
}

/** `fn <sig>` 的函数体里第一个 `<Literal> {` 字面量的深度 1 字段名。 */
function mappedFields(src, fnSignature, literalName) {
  const i = src.indexOf(fnSignature);
  if (i < 0) return null;
  const body = braceBlock(src, i + fnSignature.length);
  if (body === null) return null;
  const j = body.indexOf(`${literalName} {`);
  if (j < 0) return null;
  const lit = braceBlock(body, j + literalName.length);
  return lit === null ? null : topLevelRustFields(lit);
}

const rustSrcAll = rustFiles.map((f) => stripComments(readFileSync(f, 'utf8'))).join('\n');
const kotlinSrcAll = kotlinFiles.map((f) => stripComments(readFileSync(f, 'utf8'))).join('\n');

// ════════════════════════════════════════════════════════════════════════════
// A11：核对 Rust、正式 Activity、唯一白名单命令接收者和直接 SAF 入口。
const commandFiles = new Set([...kotlinCommands.values()].map(({ file }) => file));
if (commandFiles.size !== 1) hardFail('A11 正式 Android 命令必须由同一接收者拥有。');
const [commandFile] = commandFiles;
const commandSource = stripComments(readFileSync(commandFile, 'utf8'));
const commandClass = /internal class (\w+)\(private val activity: PolarisNativeActivity\)/.exec(commandSource)?.[1];
const commandPackage = /^package ([\w.]+)$/m.exec(commandSource)?.[1];
if (!commandClass || !commandPackage) hardFail('A11 取不到 Android 正式命令接收者。');
const commandFileRelative = commandFile.slice(KOTLIN_SRC.length + 1).split(sep).join('/');
if (commandFileRelative !== commandPackage.replace(/\./g, '/') + '/' + commandClass + '.kt') {
  fail('A11 命令接收者的 Kotlin 文件路径必须与 package 和类名一致。');
}
const nativeActivityKotlin = stripComments(readFileSync(
  join(KOTLIN_SRC, 'com/polaris2/app/PolarisNativeActivity.kt'), 'utf8'));
const commandAdapter = stripComments(readFileSync(join(KOTLIN_SRC, 'com/polaris2/app/vpn/NativeSystemCommands.kt'), 'utf8'));
const nativeAndroidRust = stripComments(readFileSync(join(RUST_SRC, 'android_ui.rs'), 'utf8'));
const commandKeep = readFileSync(join(ROOT, 'app/mobile/android/app/proguard-rules.pro'), 'utf8');
const dispatch = (kotlinFnBody(nativeActivityKotlin, 'dispatchSystemCommand') ?? '').replace(/\s+/g, '');
const adapter = commandAdapter.replace(/\s+/g, '');
if (!/run_system_command\s*\(\s*command\s*,\s*payload\s*\)/.test(rustSrcAll) ||
    !nativeActivityKotlin.includes('import ' + commandPackage + '.' + commandClass) ||
    !nativeActivityKotlin.includes('private val vpnPlugin = ' + commandClass + '(this)') ||
    !nativeActivityKotlin.includes('private val systemCommands = NativeSystemCommands(vpnPlugin)') ||
    /\b(?:PluginManager|WRY_TRANSPORT)\b/.test(nativeActivityKotlin + commandSource + commandAdapter) ||
    !/host\.dispatch\(id, command, payload\)/.test(nativeAndroidRust) ||
    !nativeAndroidRust.includes('jni_str!("dispatchSystemCommand")') ||
    !dispatch.includes('current.get()!==this||isFinishing||isDestroyed') ||
    !dispatch.includes('rejectWindowCommand(id,"ORIGIN_UNAVAILABLE","TheAndroidwindowclosed")') ||
    !dispatch.includes('systemCommands.dispatch(command,payload){success,error->nativeWindowCommandResult(id,success,error)}') ||
    !adapter.includes('isAnnotationPresent(Command::class.java)') ||
    !adapter.includes('method.parameterTypes.contentEquals(arrayOf(NativeCommandRequest::class.java))') ||
    !adapter.includes('method.invoke(receiver,request)') ||
    !commandKeep.includes('class ' + commandPackage + '.' + commandClass + ' {') ||
    !commandKeep.includes('@' + commandPackage + '.Command void *(' + commandPackage + '.NativeCommandRequest);') ||
    !commandKeep.includes('@' + commandPackage + '.InvokeArg class * { *; }')) {
  fail('A11 正式 Activity 必须通过唯一白名单接收者派发，并以原 JNI 回执结束调用。');
}
if (!/host\.dispatch_backup_picker\(id, default_name\)/.test(nativeAndroidRust) ||
    !/dispatchBackupPicker\(id: Int, defaultName: String\?\)[\s\S]*?pickBackupFile\(defaultName, object : BackupPickerReply/.test(nativeActivityKotlin)) {
  fail('A11 Android SAF 必须由正式 Activity 直接交给原选择器。');
}

// ════════════════════════════════════════════════════════════════════════════
// A12：**回包元素**的字段面（Kotlin 的 JSObject 工厂 ⇄ 同名 Rust 结构体）
//
// A10 只对拍 `@Command` 方法体里的 `put(`，也就是回包的**顶层**。回包里装着一个数组时
// （`listInstalledApps` 的 `{"apps": [...]}`），元素的键是在别处造的 —— 而元素的键同样会漂：
// Kotlin 把 `packageName` 改成 `pkg`、Rust 照旧读 `packageName`，两侧都编得过，
// A1/A3（名字）与 A10（顶层只有一个 `apps`）全绿，真机上表现为「应用列表整列是空的」。
//
// # 配对怎么来的：**同源命名，不是映射表**
//
// Kotlin 侧的工厂函数名与 Rust 侧的结构体名是同一个词（`installedApp` ⇄ `InstalledApp`）。
// 判据据此自动配对，不维护第三份清单 —— 清单会腐烂，而腐烂时它是静默的。
// 任一侧改名 ⇒ 配对数掉到 0 ⇒ 下面的 FLOOR 转红（**响亮**地失效，不是安静地少测）。
//
// # 射程（如实登记）
//
// 取材面只有 A11b 认领的**起停核插件文件**。别处的同名工厂不在面内；A11d 也要求相关命令由起停核插件持有。
// 本条也只覆盖「工厂函数体里就地 `put(`」的形态；用 `JSObject(jsonString)` 之类拼出来的元素看不见。
// ════════════════════════════════════════════════════════════════════════════

/** Kotlin `fun <name>(` 的函数体（含首尾大括号）；找不到返回 null。 */
function kotlinFnBody(src, name) {
  const at = src.indexOf(`fun ${name}(`);
  if (at < 0) return null;
  const open = src.indexOf('{', at);
  if (open < 0) return null;
  let depth = 0;
  for (let i = open; i < src.length; i += 1) {
    if (src[i] === '{') depth += 1;
    else if (src[i] === '}') {
      depth -= 1;
      if (depth === 0) return src.slice(open, i + 1);
    }
  }
  return null;
}

const pluginKtSrc = stripComments(readFileSync(commandFile, 'utf8'));
let elementContracts = 0;
for (const [structName, rust] of rustStructs) {
  const fnName = structName.charAt(0).toLowerCase() + structName.slice(1);
  const body = kotlinFnBody(pluginKtSrc, fnName);
  if (body === null) continue;
  const keys = [...new Set(allPutKeys(body))];
  // 同名但不造 JSObject 的普通函数不在面内（同 A10 的分流口径：按「有没有 put(」判，
  // 不按名字维护一张会烂的表）。
  if (keys.length === 0) continue;
  elementContracts += 1;

  const extra = missing(keys, rust.wireFields);
  if (extra.length > 0) {
    fail(
      `A12 ${pluginKtRel}：工厂 ${fnName}() 发的键 [${extra.join(', ')}] 不在 Rust ` +
        `${structName} 的 serde 字段面 [${rust.wireFields.join(', ')}] 里 —— Rust 侧会静默丢掉它们。`
    );
  }
  const notSent = missing(rust.requiredWireFields, keys);
  if (notSent.length > 0) {
    fail(
      `A12 ${pluginKtRel}：Rust ${structName} 的必填字段 [${notSent.join(', ')}] 在工厂 ` +
        `${fnName}() 里没有对应的 put("…") —— 少发必填键，真机上反序列化即炸。` +
        `（Kotlin 现发：[${keys.join(', ') || '无'}]）`
    );
  }
}
// The fence factory is shared by one typed command. A local generic `Response`
// in an unrelated call must never become its serde contract by name alone.
const fenceFields = ['fenceId', 'processNonce', 'state', 'runId', 'closedRunId', 'reason'];
const fenceResponse = rustStructs.get('AndroidLegacyDrainStatus');
const fenceFactory = kotlinFnBody(pluginKtSrc, 'drainObservationWire');
if (!fenceResponse || !fenceFactory || !sameSet(fenceResponse.wireFields, fenceFields) ||
    !sameSet(allPutKeys(fenceFactory), fenceFields) ||
    !rustCalls.some(call => call.command === 'legacyDrainStatus' && call.responseType === 'AndroidLegacyDrainStatus') ||
    !(kotlinCommands.get('legacyDrainStatus')?.body ?? '').includes('invoke.resolve(drainObservationWire(LegacySystemStartFence.observe(id)))')) {
  fail('A12 legacyDrainStatus must consume the exact six-field fence factory through its actual typed response');
}
if (elementContracts < 1) {
  fail(
    `A12 FLOOR：一个「工厂 ⇄ 同名结构体」配对都没对拍到（下限 1：installedApp ⇄ InstalledApp）。` +
      `要么那条腿被删了，要么两侧之一改了名 —— 同源命名是本条的配对依据，改名等于把判据摘掉。`
  );
}

// ── A6：Rust 通道声明 ⇄ Kotlin `addCommand` ─────────────────────────────────
const rustChannels = new Map(); // 前缀（小写） → libbox 通道常量名
for (const m of rustSrcAll.matchAll(
  /const\s+([A-Z][A-Z0-9_]*)_LIBBOX_COMMAND\s*:\s*&str\s*=\s*"([A-Za-z0-9_]+)"/g
)) {
  rustChannels.set(m[1].toLowerCase(), m[2]);
}
if (rustChannels.size < 2) {
  hardFail(
    `A6 FLOOR：Rust 侧只解析到 ${rustChannels.size} 条 *_LIBBOX_COMMAND 通道声明（下限 2：` +
      `CommandStatus 供 stats、CommandConnections 供四条连接需求）。要么数据面的一条腿被删了，` +
      `要么声明写法变了 —— 两种都不许静默放行。`
  );
}

const kotlinStreams = new Map(); // 前缀（小写） → 该流声明块的源码
for (const m of kotlinSrcAll.matchAll(
  /val\s+([a-z][A-Za-z0-9]*)Stream\s*=\s*object\s*:\s*CommandStream\(/g
)) {
  kotlinStreams.set(m[1].toLowerCase(), braceBlock(kotlinSrcAll, m.index + m[0].length) ?? '');
}

/** libbox 的 API 事实：订了哪个通道，帧就从哪个回调进来。 */
const CHANNEL_HANDLER = {
  CommandStatus: 'writeStatus',
  CommandConnections: 'writeConnectionEvents',
};

for (const [prefix, channel] of rustChannels) {
  const block = kotlinStreams.get(prefix);
  if (block === undefined) {
    fail(
      `A6：Rust 声明 ${prefix.toUpperCase()}_LIBBOX_COMMAND = "${channel}"，Kotlin 侧却没有 ` +
        `\`val ${prefix}Stream = object : CommandStream(…)\` —— 这条 topic 在 Android 上没有供数流。` +
        `（Kotlin 现有流：${[...kotlinStreams.keys()].join(', ') || '无'}）`
    );
    continue;
  }
  const added = [...block.matchAll(/addCommand\(\s*Libbox\.([A-Za-z0-9_]+)\s*\)/g)].map((x) => x[1]);
  if (added.length !== 1 || added[0] !== channel) {
    fail(
      `A6 ${prefix}Stream：Rust 声明它订 \`${channel}\`，Kotlin 侧实际 addCommand 的是 ` +
        `[${added.join(', ') || '（一个都没有）'}] —— 订阅面与声明面漂了。摘掉 addCommand 两侧都编得过，` +
        `真机上表现为「那个屏永远空着、且没有任何错误」。`
    );
    continue;
  }
  // ── A7：订了通道，就必须真的把帧落进缓冲 ────────────────────────────────
  const handler = CHANNEL_HANDLER[channel];
  if (!handler) {
    fail(
      `A7 ${prefix}Stream：通道 \`${channel}\` 不在本门认识的 libbox 回调映射表里 ` +
        `（${Object.keys(CHANNEL_HANDLER).join(' / ')}）—— 新订了一条通道就要一并说明它的帧从哪个回调来，` +
        `否则 A7 对它是空跑。`
    );
    continue;
  }
  const at = block.indexOf(`override fun ${handler}(`);
  if (at < 0) {
    fail(
      `A7 ${prefix}Stream：订了 \`${channel}\` 却没有在这条流自己的声明块里 override ` +
        `\`${handler}\` —— 会落到基类的空实现上，帧收到即扔，且没有任何错误。`
    );
    continue;
  }
  const handlerBody = braceBlock(block, at + `override fun ${handler}(`.length) ?? '';
  if (!handlerBody.includes('enqueue(')) {
    fail(
      `A7 ${prefix}Stream：\`${handler}\` 的方法体里没有 \`enqueue(\` —— 订阅接上了，数据却没进缓冲。` +
        `这正是「门只守了订阅、没守数据」那个洞。`
    );
  }
}
for (const prefix of kotlinStreams.keys()) {
  if (!rustChannels.has(prefix)) {
    fail(
      `A6 反向：Kotlin 有 \`${prefix}Stream\`，Rust 侧却没有 ${prefix.toUpperCase()}_LIBBOX_COMMAND ` +
        `声明 —— 要么它是死代码，要么 Rust 侧的消费腿被删了。`
    );
  }
}

// ── A6b：Android 通道映射覆盖统计引擎的 Topic ─────────────────────────────────
const topicSourceRaw = /const\s+TOPIC_SOURCE\s*:[^=]*=\s*&\[([\s\S]*?)\]\s*;/.exec(rustSrcAll);
if (!topicSourceRaw) {
  hardFail('A6b：Rust 侧解析不到 TOPIC_SOURCE —— 判据塌了，不许当成「topic 都有来源」');
}
const topicSource = [...topicSourceRaw[1].matchAll(/\(\s*"([a-z]+)"\s*,\s*([A-Z][A-Z0-9_]*)\s*\)/g)].map(
  (m) => [m[1], m[2].replace(/_LIBBOX_COMMAND$/, '').toLowerCase()]
);

const statsRegistry = stripComments(readFileSync(
  join(ROOT, 'crates', 'stats-engine', 'src', 'subscription.rs'), 'utf8',
));
const topicEnum = /\bpub\s+enum\s+Topic\s*\{/.exec(statsRegistry);
const topicEnumBody = topicEnum ? braceBlock(statsRegistry, topicEnum.index) : null;
const topicVariants = (topicEnumBody ?? '').split(',').map((name) => name.trim()).filter(Boolean);
if (topicVariants.some((name) => !/^[A-Z][A-Za-z0-9]*$/.test(name)) || topicVariants.length < 5) {
  hardFail('A6b：无法解析统计引擎 Topic 的至少五个订阅主题');
}
// Stats source tests use the same name for the Connections aggregate projection.
const engineTopics = topicVariants.map((name) => name === 'Connections' ? 'aggregate' : name.toLowerCase());
const declaredTopics = topicSource.map(([t]) => t);
if (new Set(declaredTopics).size !== declaredTopics.length || !sameSet(declaredTopics, engineTopics)) {
  fail(
    `A6b：Android TOPIC_SOURCE [${declaredTopics.join(', ')}] 与统计引擎 Topic [${engineTopics.join(', ')}] 不一致。`
  );
}
for (const [topic, prefix] of topicSource) {
  if (!kotlinStreams.has(prefix)) {
    fail(
      `A6b：topic \`${topic}\` 声明由 ${prefix.toUpperCase()}_LIBBOX_COMMAND 供数，` +
        `而 Kotlin 侧没有对应的 \`${prefix}Stream\` —— 这个屏在 Android 上拿不到数据。`
    );
  }
}

// ── A8 / A9：帧字段面（Kotlin 编码器 ⇄ Rust 桥载荷 ⇄ 桌面映射字面量）────────
const FRAME_CONTRACTS = [
  {
    what: '连接',
    encoder: 'fun encodeConnection(',
    bridgeStruct: 'BridgeConnection',
    desktopFn: 'fn daemon_conn_to_engine(',
    desktopLiteral: 'SingBoxConnection',
    floor: 10,
  },
  {
    what: 'Status',
    encoder: 'fun encodeStatus(',
    bridgeStruct: 'BridgeStatus',
    transportFields: ['observed_at_ms'],
    desktopFn: 'fn daemon_status_to_engine(',
    desktopLiteral: 'SingBoxStatus',
    floor: 8,
  },
];

for (const c of FRAME_CONTRACTS) {
  const bridge = rustStructs.get(c.bridgeStruct);
  if (!bridge) {
    hardFail(`A8：Rust 桥载荷 ${c.bridgeStruct} 的结构体没解析到 —— 判据塌了，不许当成「字段都对得上」`);
  }
  if (bridge.fields.length < c.floor) {
    hardFail(
      `A8 FLOOR：${c.bridgeStruct} 只解析到 ${bridge.fields.length} 个字段（下限 ${c.floor}）—— 正则塌了`
    );
  }

  const at = kotlinSrcAll.indexOf(c.encoder);
  if (at < 0) {
    fail(`A8：Kotlin 侧找不到 \`${c.encoder}\` —— ${c.what}帧的编码器没了，或改了名而 Rust 侧没跟`);
  } else {
    const keys = topLevelPutKeys(braceBlock(kotlinSrcAll, at + c.encoder.length) ?? '');
    if (!sameSet(keys, bridge.wireFields)) {
      fail(
        `A8 ${c.what}帧：Kotlin 编码器发的键 [${keys.join(', ')}] 与 Rust ${c.bridgeStruct} 的线上` +
          `字段 [${bridge.wireFields.join(', ')}] 不一致（Kotlin 少发：` +
          `[${missing(bridge.wireFields, keys).join(', ') || '无'}]；Kotlin 多发：` +
          `[${missing(keys, bridge.wireFields).join(', ') || '无'}]）。少发即真机上整条流反序列化报错，` +
          `多发则两侧字段面开始漂。`
      );
    }
  }

  const desktop = mappedFields(rustSrcAll, c.desktopFn, c.desktopLiteral);
  if (desktop === null) {
    hardFail(
      `A9：解析不到桌面映射 \`${c.desktopFn}\` 里的 ${c.desktopLiteral} 字面量 —— 判据塌了`
    );
  }
  if (desktop.length < c.floor) {
    hardFail(`A9 FLOOR：桌面 ${c.desktopLiteral} 字面量只解析到 ${desktop.length} 个字段（下限 ${c.floor}）`);
  }
  // Timing metadata is required by A8 but is not a displayed engine field.
  const payloadFields = bridge.fields.filter((field) => !(c.transportFields ?? []).includes(field));
  if (!sameSet(payloadFields, desktop)) {
    fail(
      `A9 ${c.what}帧：Android 桥的 ${c.bridgeStruct} 字段 [${bridge.fields.join(', ')}] 与桌面 ` +
        `${c.desktopFn.replace('fn ', '')} 实际映射的 [${desktop.join(', ')}] 不一致（Android 少映：` +
        `[${missing(desktop, bridge.fields).join(', ') || '无'}]；Android 多映：` +
        `[${missing(bridge.fields, desktop).join(', ') || '无'}]）。这两组字段决定 aggregate / detail 的` +
        `输出内容 —— 不一致就是同一个界面在两个平台显示不同的东西。`
    );
  }
}

// ════════════════════════════════════════════════════════════════════════════
// A13：**不经桥的起核**有配置来源（always-on / 开机自动连接 / 系统重拉）
//
// 缺陷形态（2026-09-25 盘点）：配置只在进程内存里，`BoxService.startKernel` 在没有桥调用时拿到 null
// ⇒ 抛错自停 ⇒ 设置页引导用户去开的「始终开启的 VPN」**一定**起不来。两侧都编得过，A1–A12 全绿。
//
//  A13a 正面：`startKernel` 交给共享 native Start 的配置变量，必须是「桥配置 ?: SystemStart.load(…)」。
//       共享入口在同一 server 上调用 typed Start，只有找不到该方法时才调用旧入口。
//  A13b 同一份字节：`SystemStart` 经 AndroidRuntimePaths 读 `context.dataDir` 下的配置文件。
//       Rust 从原生 Activity 读取同一 dataDir，并用 AndroidStartupProfile 和 runtime_config_path
//       派生子目录和文件名。两端的子目录和文件名字面量必须相同。
//  A13c 存放面：准入摘要住 `noBackupFilesDir`；`SystemStart.kt` 里不许出现外部存储 / 可备份目录 API。
//  A13d 用户意图：`SystemStart.forget(` 必须出现在四个「用户要断开」的入口（插件 `stop` 命令且排在
//       幂等早退 `beginStop` 之前、BoxService 的停机广播接收器、`onRevoke`、磁贴和小组件的 `disconnect`）；`SystemStart.persistRuntime(`
//       必须出现在 `startKernel` 里。
//  A13g 快捷磁贴与小组件：用户断开后仍能由用户自己的点击连上。它认的是另一份摘要，恢复准入的
//       入口只在点击里；`load`（系统发起的起核）只认 `forget` 会删的那份。
//  A13e 开机接收器：manifest 注册 `.vpn.BootReceiver` 收 BOOT_COMPLETED；`onReceive` 里
//       开关 / VPN 授权 / 准入三道判定都排在 `startForegroundService(` 之前。
//
// 取材：代码结构类断言在「剥注释 + 抹字符串内容」之后的面上判（注释或日志串里写一句
// `?: SystemStart.load(` 喂不饱它）；路径字面量类断言在「只剥注释」的面上取值。两种面的切点
// 各有一条合成输入自检（见下方 a13SelfCheck）。
// ════════════════════════════════════════════════════════════════════════════

/** 在已剥注释的源码上再把字符串字面量的**内容**抹成空格（保留引号与换行，偏移不变）。 */
function blankStrings(src) {
  const out = src.split('');
  let i = 0;
  while (i < src.length) {
    if (src[i] === '"') {
      let j = i + 1;
      while (j < src.length && src[j] !== '"') {
        if (src[j] === '\\') j += 1;
        else if (src[j] !== '\n') out[j] = ' ';
        j += 1;
      }
      for (let k = i + 1; k < Math.min(j, src.length); k += 1) if (out[k] !== '\n') out[k] = ' ';
      i = j + 1;
      continue;
    }
    i += 1;
  }
  return out.join('');
}

/** 找唯一的共享 Start。两侧 marker 和配置来源都绑定这次调用。 */
function a13StartCall(startKernelBody) {
  const body = startKernelBody ?? '';
  const calls = [...body.matchAll(/\bAndroidRuntimeTailscaleBridge\s*\.\s*startMain\s*\(/g)];
  if (calls.length !== 1 || /\bstartOrReloadService\w*\s*\(/.test(body)) return null;
  const [call] = calls;
  const args = /^\s*server\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\s*,\s*OverrideOptions\s*\(\s*\)\s*,\s*runtimePersistenceHandler\s*\(\s*attempt\s*,\s*server\s*\)\s*\)/
    .exec(body.slice(call.index + call[0].length));
  return args ? { at: call.index, config: args[1] } : null;
}

/** A13a 的判定本体（抽出来给自检复用）。返回 null = 通过，否则是失败原因。 */
function a13aVerdict(startKernelBody, nativeStart) {
  if (!startKernelBody) return '切不出 BoxService.startKernel 的函数体';
  if (!nativeStart) return 'startKernel 必须恰好一次经 AndroidRuntimeTailscaleBridge.startMain 传入原 server、配置和持久化 handler';
  const v = nativeStart.config;
  const decl = new RegExp(`val\\s+${v}\\s*=\\s*([^\\n]+)`).exec(startKernelBody);
  if (!decl) return `交给内核的变量 ${v} 没有在 startKernel 里声明`;
  const m = /^([A-Za-z_][A-Za-z0-9_.()]*)\s*\?:\s*SystemStart\.load\(/.exec(decl[1].trim());
  if (!m) return `交给内核的 ${v} = ${decl[1].trim()} —— 不是「桥配置 ?: SystemStart.load(…)」，无桥调用时没有配置来源`;
  const left = m[1];
  if (left === 'VpnBridge.currentConfig()') return null;
  const leftDecl = new RegExp(`val\\s+${left}\\s*=\\s*VpnBridge\\.currentConfig\\(\\)`).exec(startKernelBody);
  return leftDecl ? null : `「?:」左侧 ${left} 不是取自 VpnBridge.currentConfig()`;
}

function a13StartBracketed(body, nativeStart) {
  if (!nativeStart) return false;
  const gates = [...body.matchAll(/^[ \t]*SystemStart\.requireLegacyAllowed\(\s*service\s*\)[ \t]*$/gm)];
  return gates.some((gate) => gate.index < nativeStart.at) && gates.some((gate) => gate.index > nativeStart.at);
}

/** 校验固定的分支与调用参数。逐 token 比较保留方法名字符串，允许 Kotlin 排版变化。 */
function a13NativeBridgeVerdict(bridge) {
  const tokens = (source) => (source?.match(/"(?:[^"\\]|\\.)*"|[A-Za-z0-9_]+|[^\s]/g) ?? []).join(' ');
  const start = kotlinFnBody(bridge, 'startMain');
  if (tokens(start) !== tokens(`{
    val methods = server.javaClass.methods.filter { it.name == "startOrReloadServiceWithTailscaleStartup" }
    if (methods.isEmpty()) {
      server.startOrReloadServiceWithRetryableRuntimePersistence(config, options, handler)
      return null
    }
    val method = methods.single()
    check(method.returnType == String::class.java &&
      method.parameterTypes.contentEquals(arrayOf(String::class.java, OverrideOptions::class.java, RuntimePersistenceHandler::class.java)))
    return invoke(server, method, config, options, handler) as String
  }`)) return 'startMain 必须在原 server 上择一调用 typed Start 或因缺少符号调用旧入口';

  const invoke = tokens(bridge.slice(bridge.indexOf('fun invoke(')));
  const expected = tokens(`fun invoke(receiver: Any, method: Method, vararg args: Any?): Any? = try {
    method.invoke(receiver, *args)
  } catch (failure: InvocationTargetException) {
    throw failure.targetException
  }`);
  if (!invoke.startsWith(expected) || /^(?:catch|finally)\b/.test(invoke.slice(expected.length).trimStart())) {
    return '反射调用必须只向原接收方传原参数一次，并传播原生错误';
  }
  return null;
}

/** 切点自检：必须同时识别配置来源、唯一实际调用和两侧 marker。 */
function a13SelfCheck(bridge) {
  const code = (t) => blankStrings(stripComments(t));
  const guard = 'SystemStart.requireLegacyAllowed(service)';
  const call = 'AndroidRuntimeTailscaleBridge.startMain(server, config, OverrideOptions(), runtimePersistenceHandler(attempt, server))';
  const body = (config, before = guard, after = guard, start = call) => kotlinFnBody(code(`
    private fun startKernel() {
      val bridge = VpnBridge.currentConfig()
      ${config}
      ${before}
      ${start}
      ${after}
    }
  `), 'startKernel');
  const config = 'val config = bridge ?: SystemStart.load(service)';
  const valid = (start) => a13aVerdict(start, a13StartCall(start)) === null;
  const guarded = (start) => a13StartBracketed(start, a13StartCall(start));
  const good = body(config);
  if (!valid(good) || !guarded(good)) hardFail('A13 自检：正确的共享启动入口或前后 marker 未被识别');
  for (const bad of [
    body('// val config = bridge ?: SystemStart.load(service)\nval config = bridge ?: error("x")'),
    body('val config = bridge ?: error("?: SystemStart.load(")'),
    body(config, guard, guard, `val fake = "${call}"`),
    body(config, guard, guard, `${call}\n${call}`),
    body(config, guard, guard, call.replace('Handler(attempt, server)', 'Handler(attempt, other)')),
  ]) {
    if (valid(bad)) hardFail('A13 自检：未拒绝伪造、重复或断开原身份的共享启动入口');
  }
  if (guarded(body(config, `// ${guard}`)) || guarded(body(config, guard, `val fake = "${guard}"`))) {
    hardFail('A13 自检：注释或字符串冒充了 native Start 前后 marker');
  }

  for (const [from, to] of [
    [/methods\s*\.\s*isEmpty\s*\(\s*\)/, 'methods.size != 1'],
    [/\breturn\s+null\b/, ''],
    [/\(\s*config\s*,\s*options\s*,\s*handler\s*\)/, '(otherConfig, options, handler)'],
    [/invoke\s*\(\s*server\s*,\s*method\s*,\s*config\s*,\s*options\s*,\s*handler\s*\)/, 'invoke(server, method, config, options, otherHandler)'],
    [/method\s*\.\s*invoke\s*\(\s*receiver\s*,\s*\*\s*args\s*\)/, 'method.invoke(otherServer, *args)'],
    [/throw\s+failure\s*\.\s*targetException\b/, 'return null'],
  ]) {
    const changed = bridge.replace(from, to);
    if (changed === bridge || a13NativeBridgeVerdict(changed) === null) {
      hardFail(`A13 自检：未拒绝启动入口中的 ${from} 变动`);
    }
  }
}

{
  const VPN_DIR = join(KOTLIN_SRC, 'com', 'polaris2', 'app', 'vpn');
  const readKt = (name) => {
    const f = join(VPN_DIR, name);
    if (!existsSync(f)) hardFail(`A13：找不到 ${f}`);
    const noComments = stripComments(readFileSync(f, 'utf8'));
    return { noComments, code: blankStrings(noComments) };
  };
  const box = readKt('BoxService.kt');
  const bridge = readKt('AndroidRuntimeTailscaleBridge.kt');
  const sys = readKt('SystemStart.kt');
  const boot = readKt('BootReceiver.kt');
  const plugin = { code: blankStrings(pluginKtSrc) };

  // A13a
  const startKernel = kotlinFnBody(box.code, 'startKernel');
  const nativeStart = a13StartCall(startKernel);
  const a = a13aVerdict(startKernel, nativeStart);
  if (a !== null) fail(`A13a BoxService.startKernel：${a}（系统发起的起核会以「桥没有交来配置」自停）`);
  const bridgeProblem = a13NativeBridgeVerdict(bridge.noComments);
  if (bridgeProblem !== null) fail(`A13a AndroidRuntimeTailscaleBridge：${bridgeProblem}`);
  else a13SelfCheck(bridge.noComments);

  // A13b
  const ktConst = (name) =>
    new RegExp(`const\\s+val\\s+${name}\\s*=\\s*"([^"]+)"`).exec(sys.noComments)?.[1] ?? null;
  const paths = stripComments(readFileSync(join(KOTLIN_SRC, 'com/polaris2/app/AndroidRuntimePaths.kt'), 'utf8'));
  const ktSubdir = /const\s+val\s+RUST_CONFIG_SUBDIR\s*=\s*"([^"]+)"/.exec(paths)?.[1] ?? null;
  if (!/fun\s+configRoot\(context:\s*Context\)\s*:\s*File\s*=\s*File\(context\.dataDir,\s*RUST_CONFIG_SUBDIR\)/.test(paths)) {
    fail('A13b AndroidRuntimePaths 必须只派生 context.dataDir 下的正式配置根');
  }
  const ktFile = ktConst('RUST_RUNTIME_CONFIG_FILE');
  const rustRuntimePath = (() => {
    const at = rustSrcAll.indexOf('fn runtime_config_path(');
    if (at < 0) return null;
    return /\.join\(\s*"([^"]+)"\s*\)/.exec(braceBlock(rustSrcAll, at) ?? '')?.[1] ?? null;
  })();
  const profileSource = stripComments(readFileSync(join(RUST_SRC, 'android_product_init.rs'), 'utf8'));
  const profile = braceBlock(profileSource, profileSource.indexOf('fn from_app_config_dir<')) ?? '';
  const rustSubdir = /AndroidStartupProfilePath::Resolved\(directory\.join\("([^"]+)"\)\)/.exec(profile)?.[1];
  if (!ktSubdir || !ktFile) fail('A13b 正式配置路径：抠不出 RUST_CONFIG_SUBDIR / RUST_RUNTIME_CONFIG_FILE 常量');
  if (!rustRuntimePath) fail('A13b Rust：抠不出 runtime_config_path 的 join("<文件名>") —— 判据塌了');
  if (!rustSubdir ||
      !/let data = host\.config_base\(\);\s*let profile = AndroidStartupProfile::from_app_config_dir\(data,/.test(nativeAndroidRust) ||
      !/fun appConfigBase\(\): String = dataDir\.absolutePath/.test(nativeActivityKotlin)) {
    fail('A13b 正式 Activity 与 Rust 初始化必须共同使用 dataDir 下的配置子目录');
  }
  if (ktFile && rustRuntimePath && ktFile !== rustRuntimePath) {
    fail(`A13b 配置文件名：Kotlin 读 "${ktFile}"，Rust 写 "${rustRuntimePath}" —— 系统起核读不到 Rust 落的那一份`);
  }
  if (ktSubdir && rustSubdir && ktSubdir !== rustSubdir) {
    fail(`A13b 配置子目录：Kotlin 读 "${ktSubdir}"，Rust 写 "${rustSubdir}" —— 系统起核读不到 Rust 落的那一份`);
  }
  // 表达式体函数（`fun runtimeConfig(…): File = File(…)`）没有大括号块：取到下一个空行为止。
  const rcAt = sys.code.indexOf('fun runtimeConfig(');
  const runtimeConfigFn = rcAt < 0 ? '' : sys.code.slice(rcAt, sys.code.indexOf('\n\n', rcAt));
  if (!/File\(AndroidRuntimePaths\.configRoot\(context\),\s*RUST_RUNTIME_CONFIG_FILE\)/.test(runtimeConfigFn)) {
    fail('A13b SystemStart.runtimeConfig 没有从 AndroidRuntimePaths 共享正式配置根');
  }
  if (!/runtimeConfig\(/.test(kotlinFnBody(sys.code, 'load') ?? '')) {
    fail('A13b SystemStart.load 没有读 runtimeConfig(…) —— 读的不是 Rust 落的那一份');
  }

  // A13c
  if (!/File\(\s*context\.noBackupFilesDir\s*,\s*STARTED_DIGEST_FILE\s*\)/.test(sys.code)) {
    fail('A13c 准入摘要不在 noBackupFilesDir（它决定系统能否不经用户起隧道，不得随备份恢复到别的设备）');
  }
  for (const banned of ['getExternalFilesDir', 'externalCacheDir', 'Environment.getExternal', 'filesDir,', '.filesDir)']) {
    if (sys.code.includes(banned)) fail(`A13c SystemStart.kt 出现了 ${banned} —— 标记只许放 noBackupFilesDir`);
  }

  // A13d
  const stopCmd = kotlinFnBody(plugin.code, 'stop') ?? '';
  const forgetAt = stopCmd.indexOf('SystemStart.forget(');
  const beginStopAt = stopCmd.indexOf('VpnBridge.beginStop(');
  if (forgetAt < 0 || beginStopAt < 0 || forgetAt > beginStopAt) {
    fail('A13d 插件 stop 命令：SystemStart.forget( 缺失或排在 beginStop 的幂等早退之后 —— 用户断开后系统仍会把隧道连回去');
  }
  const receiverAt = box.code.indexOf('object : BroadcastReceiver()');
  if (!(braceBlock(box.code, receiverAt) ?? '').includes('SystemStart.forget(')) {
    fail('A13d BoxService 停机广播接收器（通知栏「断开」）里没有 SystemStart.forget(');
  }
  if (!(kotlinFnBody(box.code, 'onRevoke') ?? '').includes('SystemStart.forget(')) {
    fail('A13d BoxService.onRevoke 里没有 SystemStart.forget(');
  }
  if (!(kotlinFnBody(readKt('QuickControls.kt').code, 'disconnect') ?? '').includes('SystemStart.forget(')) {
    fail('A13d QuickControls.disconnect 里没有 SystemStart.forget( —— 进程被杀后没有服务收停机广播，准入会留着');
  }
  if (!(startKernel ?? '').includes('SystemStart.persistRuntime(')) {
    fail('A13d BoxService.startKernel 里没有 SystemStart.persistRuntime( —— 经桥起核成功后从不记下，系统起核恒被拒');
  }

  // A13g：用户断开后还留着一份摘要，只给用户自己的点击用；系统发起的起核一步都不能沾上它。
  if (!/File\(\s*context\.noBackupFilesDir\s*,\s*LAST_START_DIGEST_FILE\s*\)/.test(sys.code)) {
    fail('A13g 上次成功起核的摘要不在 noBackupFilesDir');
  }
  if (!/[^\w.]digestFile\(context\)\.readText\(/.test(kotlinFnBody(sys.code, 'load') ?? '')) {
    fail('A13g SystemStart.load 读的不是 forget 会删的那份摘要 —— 用户断开后系统仍会把隧道连回去');
  }
  if (!/[^\w.]digestFile\(context\)\.delete\(/.test(kotlinFnBody(sys.code, 'forget') ?? '')) {
    fail('A13g SystemStart.forget 没有删系统自启的准入摘要');
  }
  const callers = (pattern) => collect(KOTLIN_SRC, '.kt')
    .filter((file) => pattern.test(blankStrings(stripComments(readFileSync(file, 'utf8')))))
    .map((file) => file.slice(VPN_DIR.length + 1)).sort().join(', ');
  // 准入只在点击里恢复：磁贴的 onClick，和小组件按钮打开的 QuickConnectActivity。
  for (const [what, pattern, want] of [
    ['恢复准入', /SystemStart\s*\.\s*admitUserStart\b/, 'QuickControls.kt'],
    ['发起快捷连接', /QuickControls\s*\.\s*(?:connect|toggle)\b/, 'QuickTile.kt, QuickWidget.kt'],
  ]) {
    const got = callers(pattern);
    if (got !== want) fail(`A13g ${what}的调用方是 [${got}]，应恰好是 [${want}] —— 只有用户的点击可以这么做`);
  }
  const widget = readKt('QuickWidget.kt').code;
  if (widget.search(/QuickControls\s*\.\s*connect\b/) < widget.indexOf('class QuickConnectActivity')) {
    fail('A13g 小组件在 QuickConnectActivity 之外发起了连接 —— 系统的更新广播会替用户连上');
  }
  if (!(kotlinFnBody(readKt('QuickTile.kt').code, 'onClick') ?? '').includes('QuickControls.toggle(')) {
    fail('A13g 磁贴的连接不在 onClick 里');
  }
  const quickRust = readFileSync(join(ROOT, 'app', 'src', 'runtime', 'proxy', 'quick_connect.rs'), 'utf8');
  const configRust = readFileSync(join(ROOT, 'app', 'src', 'runtime', 'config.rs'), 'utf8');
  for (const [name, rust] of [
    ['QUICK_CONNECT_FILE', /const QUICK_CONNECT_FILE: &str = "([^"]+)"/.exec(quickRust)?.[1]],
    ['RUST_USER_CONFIG_FILE', /let path = dir\.join\("([^"]+)"\)/.exec(configRust)?.[1]],
  ]) {
    if (!rust || ktConst(name) !== rust) fail(`A13g ${name}：Kotlin 读 "${ktConst(name)}"，Rust 写 "${rust}"`);
  }
  const quickFields = [...quickRust.replace(/#\[serde\(flatten\)\]\n.*/, '').matchAll(/struct Quick(?:Choice|Connect) \{([\s\S]*?)\n\}/g)]
    .map((m) => m[1]).join('\n');
  const quickReads = [...(readKt('QuickControls.kt').noComments + sys.noComments)
    .matchAll(/\.opt(?:String|JSONObject)\("(\w+)"\)/g)].map((m) => m[1]).sort().join(',');
  const quickWrites = [...quickFields.matchAll(/^\s*(\w+):/gm)].map((m) => camel(m[1])).sort().join(',');
  if (quickReads !== quickWrites || quickWrites === '') {
    fail(`A13g 快捷连接状态的键：Kotlin 读 [${quickReads}]，Rust 写 [${quickWrites}]`);
  }

  // A13f: managed marker exists from Preparing; an old digest cannot bypass it.
  const markerSource = readFileSync(join(ROOT, 'crates', 'store', 'src', 'mesh_guard.rs'), 'utf8');
  const rustMarker = /REQUIRED_MARKER_FILE:\s*&str\s*=\s*"([^"]+)"/.exec(markerSource)?.[1];
  const ktMarker = ktConst('MANAGED_MARKER_FILE');
  if (!rustMarker || !ktMarker || rustMarker !== ktMarker) {
    fail('A13f Kotlin 受管 marker 文件名与 Rust REQUIRED_MARKER_FILE 不一致');
  }
  const markerGate = kotlinFnBody(sys.code, 'requireLegacyAllowed') ?? '';
  if (!markerGate.includes('Os.stat(') || !markerGate.includes('OsConstants.ENOENT')) {
    fail('A13f SystemStart 不能证明 marker 不存在（仅 ENOENT 可放行）');
  }
  for (const name of ['load', 'persistRuntime']) {
    if (!(kotlinFnBody(sys.code, name) ?? '').includes('requireLegacyAllowed(')) {
      fail(`A13f SystemStart.${name} 缺少从 Preparing 起的旧摘要阻断`);
    }
  }
  if (!a13StartBracketed(startKernel, nativeStart)) {
    fail('A13f BoxService 系统/legacy 起核没有在 native Start 前后复查 marker');
  }

  // A13e
  const manifest = readFileSync(
    join(ROOT, 'app', 'mobile', 'android', 'app', 'src', 'main', 'AndroidManifest.xml'),
    'utf8'
  ).replace(/<!--[\s\S]*?-->/g, '');
  const receiverTag = /<receiver[^>]*android:name="\.vpn\.BootReceiver"[\s\S]*?<\/receiver>/.exec(manifest)?.[0] ?? '';
  if (!receiverTag.includes('android.intent.action.BOOT_COMPLETED')) {
    fail('A13e manifest 没有注册 .vpn.BootReceiver 收 BOOT_COMPLETED —— 开机自动连接开关是个摆设');
  }
  if (!/android:exported="false"/.test(receiverTag)) {
    fail('A13e .vpn.BootReceiver 不是 exported="false" —— 别的应用能伪造一次开机替用户连上隧道');
  }
  const onReceive = kotlinFnBody(boot.code, 'onReceive') ?? '';
  const fgsAt = onReceive.indexOf('startForegroundService(');
  if (fgsAt < 0) fail('A13e BootReceiver.onReceive 里没有 startForegroundService(');
  for (const gate of ['SystemStart.bootAutoConnect(', 'VpnService.prepare(', 'SystemStart.load(']) {
    const at = onReceive.indexOf(gate);
    if (at < 0 || (fgsAt >= 0 && at > fgsAt)) {
      fail(`A13e BootReceiver.onReceive：准入判定 ${gate} 缺失或排在起服务之后`);
    }
  }
}

// ════════════════════════════════════════════════════════════════════════════
// A14：**系统自动备份**默认关、用户可开（2026-09-25 决策）
//
// 缺陷形态：清单不写 allowBackup ⇒ 平台默认开启 Auto Backup，`dataDir/polaris/` 下含节点凭据的
// user config 与 sing-box 运行配置随 Google 云备份上传、随换机迁移（D2D）带走。allowBackup 是静态
// 属性，做不成「用户可开」⇒ 由自定义 BackupAgent 在 `onFullBackup` 里读用户开关做运行期闸门。
// 云备份与 D2D 走的是同一个入口（`FullBackupDataOutput.getTransportFlags()` 带
// `FLAG_DEVICE_TO_DEVICE_TRANSFER`），平台自己的规则判定也在 `super.onFullBackup` 里。
//
//  A14a 清单：`<application>` 挂 `android:backupAgent`（解析到 Kotlin 树里一个 `: BackupAgent()` 的类）、
//       `fullBackupOnly="true"`（走文件级 Auto Backup），`allowBackup` 显式为 true（写 false 会把
//       「用户可开」整条堵死，且在 targetSdk ≥ 31 的部分设备上并不关 D2D）。
//  A14b 闸门：`onFullBackup` 里先有 `if (!isEnabled(this)) { … return … }`，`super.onFullBackup(`
//       **恰好一处**且排在闸门块之后（关 / 缺省 ⇒ 不调 super；开 ⇒ 调 super）。
//  A14c 存放面：开关文件 = `File(context.noBackupFilesDir, …)`（不随备份走，恢复不会拿旧值覆盖本机选择）；
//       agent 文件里不许出现 filesDir / 外部存储等可备份目录 API。
//  A14d 默认关：`isEnabled` ≡ `flagFile(context).exists()`（文件不存在 = 关）；`setEnabled` 开 ⇒ 写文件、
//       关 ⇒ 删文件。
//  A14e 同一份真值：插件 `setSystemBackup` / `systemBackupStatus` 读写的正是 agent 的 setEnabled / isEnabled。
//
// 取材：结构类断言在「剥注释 + 抹字符串内容」的面上判；切点各有合成输入自检（a14SelfCheck）。
// ════════════════════════════════════════════════════════════════════════════

/** A14b 的判定本体（抽出来给自检复用）。返回 null = 通过，否则是失败原因。 */
function a14bVerdict(onFullBackupBody) {
  if (!onFullBackupBody) return '切不出 onFullBackup 的函数体';
  const gate = /if\s*\(\s*!\s*isEnabled\(\s*this\s*\)\s*\)\s*\{/.exec(onFullBackupBody);
  if (!gate) return '没有 `if (!isEnabled(this)) {` 闸门 —— 开关为关时也会备份';
  const gateOpen = gate.index + gate[0].length - 1;
  const gateBody = braceBlock(onFullBackupBody, gateOpen);
  if (gateBody === null) return '闸门块配不平';
  if (!/\breturn\b/.test(gateBody)) return '闸门块里没有 return —— 关时仍会落到 super';
  const gateEnd = gateOpen + gateBody.length + 1;
  const supers = [...onFullBackupBody.matchAll(/super\.onFullBackup\(/g)].map((m) => m.index);
  if (supers.length !== 1) return `super.onFullBackup( 出现 ${supers.length} 处（期望恰好 1 处，排在闸门之后）`;
  if (supers[0] < gateEnd) return 'super.onFullBackup( 排在闸门块之前或之内 —— 开关为关时也会备份';
  return null;
}

/** 切点自检：注释/字符串里的闸门同形物不许喂饱 A14b；代码里的真形态必须被认出来。 */
function a14SelfCheck() {
  const code = (t) => blankStrings(stripComments(t));
  const body = (t) => kotlinFnBody(code(t), 'onFullBackup');
  const good = body('override fun onFullBackup(data: X) {\n if (!isEnabled(this)) {\n Log.i(T, "x")\n return\n }\n super.onFullBackup(data)\n}');
  const gateInComment = body('override fun onFullBackup(data: X) {\n // if (!isEnabled(this)) { return }\n super.onFullBackup(data)\n}');
  const gateInString = body('override fun onFullBackup(data: X) {\n Log.i(T, "if (!isEnabled(this)) { return }")\n super.onFullBackup(data)\n}');
  const superInGate = body('override fun onFullBackup(data: X) {\n if (!isEnabled(this)) {\n super.onFullBackup(data)\n return\n }\n}');
  if (a14bVerdict(good) !== null) hardFail(`A14 自检：合成的正确形态没被认出来（${a14bVerdict(good)}）—— 判据塌了`);
  if (a14bVerdict(gateInComment) === null) hardFail('A14 自检：注释里的闸门喂饱了判据 —— 剥注释失效');
  if (a14bVerdict(gateInString) === null) hardFail('A14 自检：字符串里的闸门喂饱了判据 —— 抹字符串失效');
  if (a14bVerdict(superInGate) === null) hardFail('A14 自检：闸门块里调 super 没被认出来 —— 位置判定失效');
}
a14SelfCheck();

{
  const manifestRaw = readFileSync(
    join(ROOT, 'app', 'mobile', 'android', 'app', 'src', 'main', 'AndroidManifest.xml'),
    'utf8'
  ).replace(/<!--[\s\S]*?-->/g, '');
  const appTag = /<application\b[^>]*>/.exec(manifestRaw)?.[0] ?? '';
  if (!appTag) hardFail('A14a：manifest 里切不出 <application …> 开标签 —— 判据塌了');
  const attr = (name) => new RegExp(`android:${name}="([^"]*)"`).exec(appTag)?.[1] ?? null;

  // A14a
  const agentName = attr('backupAgent');
  if (attr('allowBackup') !== 'true') {
    fail(`A14a <application> 的 android:allowBackup = ${attr('allowBackup') ?? '（未写，平台默认开且无闸门）'}，期望显式 "true" 并由 backupAgent 做运行期闸门`);
  }
  if (attr('fullBackupOnly') !== 'true') {
    fail('A14a <application> 没有 android:fullBackupOnly="true" —— 挂了 backupAgent 后平台改走 key-value，Auto Backup 的闸门形同虚设');
  }
  // 开关打开后平台会带走整个数据目录。配置副本只对本机有用，两代系统的规则都要排除它。
  const copyName = /const APPLIED_CONFIG_FILE: &str = "([^"]+)"/.exec(
    readFileSync(join(ROOT, 'app', 'src', 'runtime', 'proxy', 'quick_connect.rs'), 'utf8'))?.[1];
  for (const [name, places] of [['fullBackupContent', 1], ['dataExtractionRules', 2]]) {
    const res = /^@xml\/(\w+)$/.exec(attr(name) ?? '')?.[1];
    const rules = res ? readFileSync(join(ROOT, 'app', 'mobile', 'android', 'app', 'src', 'main', 'res', 'xml', `${res}.xml`), 'utf8') : '';
    if (!copyName || rules.split(`<exclude domain="root" path="polaris/${copyName}" />`).length - 1 !== places) {
      fail(`A14a android:${name} 没有排除 ${copyName} —— 打开系统备份后，多出的这份凭据会随备份带走`);
    }
  }
  let agent = null;
  if (!agentName) {
    fail('A14a <application> 没有 android:backupAgent —— 系统备份没有运行期闸门，凭据默认随备份上云 / 随换机迁移');
  } else {
    const ns = /namespace\s*=\s*"([^"]+)"/.exec(
      readFileSync(join(ROOT, 'app', 'mobile', 'android', 'app', 'build.gradle.kts'), 'utf8')
    )?.[1];
    if (!ns) hardFail('A14a：build.gradle.kts 里抠不出 namespace —— 判据塌了');
    const fqcn = agentName.startsWith('.') ? `${ns}${agentName}` : agentName;
    const file = join(KOTLIN_SRC, ...fqcn.split('.')) + '.kt';
    if (!existsSync(file)) {
      fail(`A14a android:backupAgent="${agentName}" 解析到 ${file.slice(ROOT.length + 1)}，文件不存在`);
    } else {
      const noComments = stripComments(readFileSync(file, 'utf8'));
      agent = { rel: file.slice(ROOT.length + 1), cls: fqcn.split('.').pop(), noComments, code: blankStrings(noComments) };
      if (!new RegExp(`class\\s+${agent.cls}\\s*:\\s*BackupAgent\\(\\)`).test(agent.code)) {
        fail(`A14a ${agent.rel} 里没有 \`class ${agent.cls} : BackupAgent()\``);
      }
    }
  }

  if (agent) {
    // A14b
    const b = a14bVerdict(kotlinFnBody(agent.code, 'onFullBackup'));
    if (b !== null) fail(`A14b ${agent.rel} onFullBackup：${b}`);

    // A14c
    if (!/File\(\s*context\.noBackupFilesDir\s*,\s*[A-Z_]+\s*\)/.test(agent.code)) {
      fail(`A14c ${agent.rel}：开关文件不在 noBackupFilesDir —— 它会随备份走，恢复时旧值覆盖新设备上的选择`);
    }
    for (const banned of ['getExternalFilesDir', 'externalCacheDir', 'Environment.getExternal', 'filesDir,', '.filesDir)', 'dataDir', 'SharedPreferences', 'getSharedPreferences']) {
      if (agent.code.includes(banned)) fail(`A14c ${agent.rel} 出现了 ${banned} —— 开关只许放 noBackupFilesDir`);
    }

    // A14d
    const isEnabledDecl = /fun\s+isEnabled\(\s*context\s*:\s*Context\s*\)\s*:\s*Boolean\s*=\s*([^\n]+)/.exec(agent.code)?.[1]?.trim();
    if (isEnabledDecl !== 'flagFile(context).exists()') {
      fail(`A14d ${agent.rel} isEnabled = ${isEnabledDecl ?? '（找不到表达式体声明）'} —— 期望 flagFile(context).exists()（文件不存在 = 关 = 默认）`);
    }
    const setBody = kotlinFnBody(agent.code, 'setEnabled') ?? '';
    const onBranch = /if\s*\(\s*enabled\s*\)\s*\{/.exec(setBody);
    const onBody = onBranch ? braceBlock(setBody, onBranch.index + onBranch[0].length - 1) ?? '' : '';
    const offPart = onBranch ? setBody.slice(onBranch.index + onBranch[0].length + onBody.length) : '';
    if (!onBranch || !/writeText\(/.test(onBody) || !/\.delete\(\)/.test(offPart)) {
      fail(`A14d ${agent.rel} setEnabled：不是「开 ⇒ 写开关文件、关 ⇒ 删开关文件」`);
    }

    // A14e
    const plug = blankStrings(pluginKtSrc);
    if (!(kotlinFnBody(plug, 'setSystemBackup') ?? '').includes(`${agent.cls}.setEnabled(`)) {
      fail(`A14e 插件 setSystemBackup 没有写 ${agent.cls}.setEnabled( —— 设置页的开关写不到 agent 读的那一份`);
    }
    if (!(kotlinFnBody(plug, 'systemBackupStatus') ?? '').includes(`${agent.cls}.isEnabled(`)) {
      fail(`A14e 插件 systemBackupStatus 没有读 ${agent.cls}.isEnabled( —— 设置页显示的不是 agent 用的那一份`);
    }
  }
}

// A15: Preserve explicit entry intents, quick-connect ownership and the
// connection that published a Taildrop notification.
{
  const appDir = join(KOTLIN_SRC, 'com/polaris2/app');
  const load = (file) => stripComments(readFileSync(join(appDir, file), 'utf8'));
  const compact = (code) => code.replace(/\s+/g, '');
  const factory = load('PolarisUiIntents.kt');
  const target = factory.indexOf('internal object PolarisUiIntents {');
  const receipt = kotlinFnBody(factory, 'taildropNotification');
  // Check the intent builders exactly. The receipt reader has its own contract below.
  if (!/^package com\.polaris2\.app$/m.test(factory) || target < 0 || !receipt ||
      compact(braceBlock(factory, target)?.replace(receipt, '{}') ?? '') !== compact(`
        private val entryActivity = PolarisNativeActivity::class.java
        private const val NOTIFICATION_RUN = "com.polaris2.app.notification.RUN"
        private const val NOTIFICATION_BIRTH = "com.polaris2.app.notification.BIRTH"
        private const val TAILDROP_ACTION = "taildrop?endpoint="
        fun launcher(context: Context): Intent = Intent(Intent.ACTION_MAIN)
          .addCategory(Intent.CATEGORY_LAUNCHER).setClass(context, entryActivity)
          .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        fun foreground(context: Context): Intent = Intent(context, entryActivity)
          .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
        fun notificationView(context: Context, uri: Uri, owner: MainKernelExactTarget): Intent =
          Intent(context, entryActivity).setAction(Intent.ACTION_VIEW).setData(uri)
            .putExtra(NOTIFICATION_RUN, owner.runId).putExtra(NOTIFICATION_BIRTH, owner.birthNonce)
            .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
        fun taildropNotification(intent: Intent): TaildropNotification? {}
      `)) {
    fail('A15 Android UI factory changed the explicit launcher target/action/category/URI/flags or added a side effect');
  }

  const quick = compact(load('vpn/QuickControls.kt'));
  const box = compact(load('vpn/BoxService.kt'));
  const notification = compact(load('vpn/ServiceNotification.kt'));
  const native = load('PolarisNativeActivity.kt');
  if (!compact(kotlinFnBody(native, 'onCreate')).includes('quickConnect.bind(this)backupSessionKey=backup.registryKeyif(savedInstanceState==null)acceptIntent(intent)') ||
      !compact(kotlinFnBody(native, 'onNewIntent')).includes('super.onNewIntent(intent)acceptIntent(intent)nativeChanged()') ||
      !compact(kotlinFnBody(native, 'acceptIntent')).includes('if(QuickControls.isConnectRequest(intent))quickConnect.request()') ||
      !compact(kotlinFnBody(native, 'onDestroy')).includes('quickConnect.unbind(this)if(!isChangingConfigurations)viewModelStore.clear()') ||
      !compact(kotlinFnBody(load('PolarisNativeActivitySession.kt'), 'onCleared')).includes('quickConnect.close()') ||
      !compact(native).includes('privatevalsessionbylazy{ViewModelProvider(this)[PolarisNativeActivitySession::class.java]}') ||
      !compact(native).includes('privatevalquickConnectget()=session.quickConnect') ||
      !compact(native).includes('funtakeQuickConnect():Boolean=settingsReady()&&quickConnect.takeWhenReady(this)!=null') ||
      !compact(native).includes('funsettingsReady():Boolean=resumed&&current.get()===this&&unlockedFrame==currentPrivacyTicket&&!localNetworkAsking')) {
    fail('A15 native quick-connect must consume the matching request once after the unlocked window is presented and permission prompts settle');
  }
  const handoff = load('QuickConnectHandoff.kt');
  if (compact(kotlinFnBody(handoff, 'takeWhenReady') ?? '') !== compact(`{
        if (this.renderer !== renderer) return null
        val result = pending
        pending = null
        return result
      }`) ||
      compact(kotlinFnBody(handoff, 'close') ?? '') !== compact(`{
        closed = true
        renderer = null
        pending = null
      }`)) {
    fail('A15 quick-connect receipt belongs to the current renderer and is consumed once');
  }
  const pending = compact(kotlinFnBody(native, 'pendingTaildropNotification') ?? '');
  const rust = compact(nativeAndroidRust);
  const required = [
    ['quick launcher', quick, `fun openApp(context: Context, connect: Boolean): Intent =
      PolarisUiIntents.launcher(context).apply { if (connect) putExtra(EXTRA_CONNECT, connectToken) }`],
    ['quick token key', quick, `private const val EXTRA_CONNECT = "com.polaris2.app.vpn.QUICK_CONNECT"`],
    ['quick token binding', quick, `private val connectToken = UUID.randomUUID().toString()`],
    ['quick authority', quick, `fun isConnectRequest(intent: Intent): Boolean =
      intent.getStringExtra(EXTRA_CONNECT) == connectToken`],
    ['reconnect notification', box, `PendingIntent.getActivity(service, 0,
      PolarisUiIntents.foreground(service), PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,)`],
    ['event notification', box, `val attempt = mainAttempt
      if (!notification.openURL.isNullOrBlank() && attempt != null) {
        val owner = MainKernelExactTarget(attempt.runId, attempt.birthNonce)
        builder.setContentIntent(PendingIntent.getActivity(service, owner.birthNonce.hashCode(),
          PolarisUiIntents.notificationView(service, Uri.parse(notification.openURL), owner),
          PendingIntent.FLAG_IMMUTABLE,),)
      }`],
    ['notification owner', compact(receipt ?? ''), `val run = intent.getStringExtra(NOTIFICATION_RUN) ?: return null
      val birth = intent.getStringExtra(NOTIFICATION_BIRTH) ?: return null
      val owner = MainKernelExactTarget(run, birth)
      return TaildropNotification(Uri.decode(tag), owner).takeIf { owner.isValid() }`],
    ['notification handoff', compact(kotlinFnBody(native, 'acceptIntent') ?? ''),
      'PolarisUiIntents.taildropNotification(intent)?.let(session::offerTaildrop)'],
    ['notification delegate', compact(load('vpn/PolarisVpnService.kt')), 'boxService.sendNotification(notification)'],
    ['notification request', pending, 'val notification = session.pendingTaildrop() ?: return null'],
    ['notification receipt', pending, '.put("receipt", notification.receipt)'],
    ['notification endpoint', pending, '.put("endpointTag", notification.endpointTag)'],
    ['notification run', pending, '.put("runId", notification.owner.runId)'],
    ['notification birth', pending, '.put("birthNonce", notification.owner.birthNonce)'],
    ['notification completion', compact(kotlinFnBody(native, 'completeTaildropNotification') ?? ''),
      'session.completeTaildrop(receipt)'],
    ['notification read JNI', rust, 'jni_str!("pendingTaildropNotification"), jni_sig!("()Ljava/lang/String;")'],
    ['notification completion JNI', rust, 'jni_str!("completeTaildropNotification"), jni_sig!("(Ljava/lang/String;)V")'],
    ['service notification', notification, `PendingIntent.getActivity(service, 0,
      PolarisUiIntents.foreground(service), PendingIntent.FLAG_IMMUTABLE,)`],
    ['service stop action', notification, `PendingIntent.getBroadcast(service, 0,
      Intent(ServiceAction.SERVICE_STOP).setPackage(service.packageName), PendingIntent.FLAG_IMMUTABLE,)`],
  ];
  for (const [entry, code, shape] of required) {
    if (code.split(compact(shape)).length !== 2) fail(`A15 Android UI intent contract changed: ${entry}`);
  }
  if ([quick, box, notification].some((code) => code.includes('MainActivity::class'))) {
    fail('A15 a system UI entry bypassed the explicit factory');
  }
}

// A16: The Wi-Fi capability changes only the receiver type. It neither admits
// a native window nor takes over result ownership from the existing Activity.
{
  const appDir = join(KOTLIN_SRC, 'com/polaris2/app');
  const load = (file) => stripComments(readFileSync(join(appDir, file), 'utf8'));
  const main = load('PolarisNativeActivity.kt');
  const host = load('WifiScenePermissionHost.kt');
  const plugin = load('vpn/PolarisVpnPlugin.kt');
  const compact = (code) => code.replace(/\s+/g, '');
  const same = (label, actual, expected) => {
    if (compact(actual ?? '') !== compact(expected)) fail(`A16 Wi-Fi scene changed: ${label}`);
  };
  const contains = (label, code, shape) => {
    if (compact(code).split(compact(shape)).length !== 2) fail(`A16 Wi-Fi scene changed: ${label}`);
  };
  same('permission-only capability', host, `package com.polaris2.app
    internal interface WifiScenePermissionHost { fun requestWifiScenePermission(complete: (Boolean) -> Unit) }`);
  contains('current Activity remains host', main, `class PolarisNativeActivity : NativeActivity(), LifecycleOwner, ViewModelStoreOwner, BackupPickerHost,
    WifiScenePermissionHost, ApkInstallPermissionActivity, ScreenOrientationHost`);
  const transport = load('WifiScenePermissionTransport.kt');
  if (/app\.tauri|androidx|import android\./.test(transport)) {
    fail('A16 Wi-Fi preflight must not depend on an Activity or the old transport');
  }
  contains('one exact Activity through typed preflight', plugin, `
    private val wifiScenePermissionTransport = WifiScenePermissionTransport<Activity>(
        readPermission = ::hasPreciseWifiPermission,
        isResumed = ::isWifiPermissionWindowResumed,
        onAlreadyGranted = { AssociatedWifi.hostPermissionChanged() },
    )`);
  same('one exact Activity through transport and native reply', kotlinFnBody(plugin, 'requestWifiScenePermission'), `{
    val origin = activity
    wifiScenePermissionTransport.request(origin) { granted ->
      invoke.resolve(JSONObject().put("granted", granted))
    }
  }`);
  same('preflight rechecks permission and never transfers a pending result', kotlinFnBody(transport, 'request'), `{
    val host = origin as? WifiScenePermissionHost
    if (readPermission(origin)) {
      onAlreadyGranted()
      reply(readPermission(origin))
    } else if (host == null || !isResumed(origin)) {
      reply(false)
    } else {
      host.requestWifiScenePermission(reply)
    }
  }`);
  same('already-granted answer rereads OS state', kotlinFnBody(plugin, 'wifiScenePermission'), `{
    invoke.resolve(JSONObject().put("granted", hasPreciseWifiPermission(activity)))
  }`);
  contains('exact-origin foreground gate', plugin, `private fun isWifiPermissionWindowResumed(origin: Activity): Boolean =
    !origin.isFinishing && !origin.isDestroyed &&
    (origin as? LifecycleOwner)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.RESUMED) == true`);
  const result = load('WifiScenePermissionResult.kt');
  if (/app\.tauri|androidx|import android\./.test(result)) {
    fail('A16 Wi-Fi reply must not depend on the Activity Result framework or old transport');
  }
  contains('one result owner per current Activity', main, `private val wifiPermission = WifiScenePermissionResult()`);
  const results = kotlinFnBody(main, 'registerResults') ?? '';
  contains('Wi-Fi reply rereads actual Android permission', results, `
    val wifiLauncher = results.register("$activityKey.wifi", this, ActivityResultContracts.RequestMultiplePermissions()) {
      AssociatedWifi.hostPermissionChanged()
      wifiPermission.finish(hasPreciseWifiPermission(this))
    }
    requestWifi = { wifiLauncher.launch(arrayOf(Manifest.permission.ACCESS_COARSE_LOCATION,
      Manifest.permission.ACCESS_FINE_LOCATION)) }`);
  same('the exact current resumed Activity owns the Wi-Fi request', kotlinFnBody(main, 'requestWifiScenePermission'), `{
    if (!isCurrentAndResumed()) { complete(false); return }
    wifiPermission.request(complete, { hasPreciseWifiPermission(this) }, requestWifi)
  }`);
  same('duplicates do not replace the original request', kotlinFnBody(result, 'request'), `{
    if (pending != null) {
      reply(readPermission())
      return
    }
    val request = Request(reply)
    pending = request
    try {
      launch()
    } catch (_: IllegalStateException) {
      if (pending === request) finish(false)
    }
  }`);
  same('clear before notifying; late reply is ignored', kotlinFnBody(result, 'finish'), `{
    val request = pending
    pending = null
    request?.reply?.invoke(granted)
  }`);
  const destroy = compact(kotlinFnBody(main, 'onDestroy') ?? '');
  const settleWifi = destroy.indexOf('wifiPermission.finish(false)');
  const destroySurface = destroy.indexOf('super.onDestroy()');
  if (!destroy.includes('if(current.get()===this)current.clear()') ||
      settleWifi <= destroy.indexOf('current.clear()') ||
      destroySurface <= settleWifi ||
      !destroy.endsWith(compact(`
        super.onDestroy()
        if (lastWindow && current.get() == null && !PolarisVpnService.hasSocketProtector()) {
            AndroidNativeAdmissionGate.ledger.admitIdleProcessExit(::nativeLastWindowClosed)
        }
      }`))) {
    fail('A16 destroying the native Activity must retire its identity and settle its Wi-Fi request before any idle process exit');
  }
  contains('LAN and Wi-Fi have different permission results', results, `
    val lanLauncher = results.register("polaris.local-network", this, ActivityResultContracts.RequestPermission()) {
      localNetworkAsking = false
      vpnPlugin.finishReadyVpnPermission()
      publishLocalNetworkNotice()
      nativeChanged()
    }
    requestLocalNetwork = { lanLauncher.launch(Manifest.permission.ACCESS_LOCAL_NETWORK) }`);
  const localNetwork = load('LocalNetworkPermission.kt');
  contains('Android SDK and permission state come from the current Activity', main, `
    private fun needsLocalNetworkPermission(): Boolean = LocalNetworkPermission.needsPermission(
      Build.VERSION.SDK_INT,
      ContextCompat.checkSelfPermission(this, Manifest.permission.ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED,
    )`);
  contains('platform permission threshold', localNetwork, `
    fun needsPermission(sdkInt: Int, granted: Boolean): Boolean =
        sdkInt >= Build.VERSION_CODES.CINNAMON_BUN && !granted`);
  contains('resume requests permission before reading the notice', kotlinFnBody(main, 'onResume') ?? '',
    'requestLocalNetworkOnce() publishLocalNetworkNotice()');
  const requestLan = kotlinFnBody(main, 'requestLocalNetworkOnce') ?? '';
  contains('set permission-in-flight before launch', requestLan, `
    if (localNetworkAsking || appearance.getBoolean("localNetworkAsked", false)) return
    localNetworkAsking = true
    appearance.edit().putBoolean("localNetworkAsked", true).apply()
    runCatching { requestLocalNetwork() }.onFailure {
      localNetworkAsking = false
      appearance.edit().remove("localNetworkAsked").apply()`);
  const notice = kotlinFnBody(main, 'publishLocalNetworkNotice') ?? '';
  contains('persist dismissal before publishing the notice', notice, `
    if (dismissed != notice.dismissed) {
      appearance.edit().putBoolean("localNetworkNoticeDismissed", notice.dismissed).apply()
    }
    val show = appearance.getBoolean("localNetworkAsked", false) && notice.isVisible(localNetworkAsking)
    if (localNetworkNoticeVisible != show) {
      localNetworkNoticeVisible = show
      nativeChanged()
    }`);
  contains('home notices remain hidden during the system prompt', localNetwork, `
    fun isVisible(promptInFlight: Boolean): Boolean = showWhenIdle && !promptInFlight`);
}

// A17: Typing the backup receiver must not change the active owner or result registry.
{
  const dir = join(KOTLIN_SRC, 'com/polaris2/app');
  const load = (file) => stripComments(readFileSync(join(dir, file), 'utf8'));
  const retained = load('BackupFilePicker.kt');
  const owner = load('BackupPickerSession.kt');
  const compact = (s) => (s ?? '').replace(/\s+/g, '');
  const exactlyOnce = (source, fragment) => compact(source).split(compact(fragment)).length === 2;
  if (compact(load('BackupPickerHost.kt')) !== compact(`package com.polaris2.app
    interface BackupPickerReply {
      fun resolve(file: String?, displayName: String? = null)
      fun reject(message: String)
    }
    internal interface BackupPickerHost {
      fun pickBackupFile(defaultName: String?, reply: BackupPickerReply)
    }`)) fail('A17 backup picker host contract changed');
  const native = load('PolarisNativeActivity.kt');
  const nativeCreate = compact(kotlinFnBody(native, 'onCreate'));
  const nativeBackup = compact(kotlinFnBody(native, 'pickBackupFile'));
  if (nativeCreate.indexOf('results.onRestoreInstanceState(') < 0 ||
      nativeCreate.indexOf('registerResults()') <= nativeCreate.indexOf('results.onRestoreInstanceState(') ||
      nativeCreate.indexOf('handleLifecycleEvent(Lifecycle.Event.ON_CREATE)') <= nativeCreate.indexOf('registerResults()') ||
      !compact(kotlinFnBody(native, 'registerResults')).includes('results.register(backup.registryKey,this,activityResult)') ||
      !nativeBackup.includes('if(!isCurrentAndResumed())') ||
      !nativeBackup.includes('backup.launch(defaultName,reply,startBackup)')) {
    fail('A17 native backup must use the current Activity and the existing picker session');
  }
  if (!exactlyOnce(native, 'private val backup by lazy { ViewModelProvider(this)[BackupFilePicker::class.java].session }') ||
      !exactlyOnce(kotlinFnBody(native, 'registerResults'), `
        val backupLauncher = results.register(backup.registryKey, this, activityResult) {
          backup.complete(it.resultCode, it.data, applicationContext.contentResolver)
        }
        startBackup = { backupLauncher.launch(it) }`) ||
      /app\.tauri|androidx|\b(?:ViewModel|Invoke|JSObject|ActivityResult|ActivityResultLauncher)\b/.test(owner) ||
      native.includes('import app.tauri.plugin.Invoke') ||
      !exactlyOnce(retained, 'val session = BackupPickerSession { viewModelScope }') ||
      !exactlyOnce(retained, 'override fun onCleared() { session.close() }')) {
    fail('A17 Android backup lifecycle owner must not own the result or IPC transport');
  }
  if (!exactlyOnce(owner, 'val registryKey = "polaris.backup-file-picker.${UUID.randomUUID()}"') ||
      /\b(?:SavedStateHandle|Bundle)\b/.test(retained + '\n' + owner)) {
    fail('A17 backup result identity belongs to the carried session, not to a restored pending reply');
  }
  const settlement = kotlinFnBody(owner, 'complete') ?? '';
  const custody = load('BackupPickerCustody.kt');
  if (/app\.tauri|androidx|import android\./.test(custody) ||
      !exactlyOnce(owner, 'private val custody = BackupPickerCustody()') ||
      !exactlyOnce(owner, 'fun launch(defaultName: String?, reply: BackupPickerReply, launchIntent: (Intent) -> Unit)') ||
      !exactlyOnce(owner, 'fun complete(resultCode: Int, data: Intent?, resolver: ContentResolver)') ||
      !exactlyOnce(kotlinFnBody(owner, 'launch'), 'launchIntent(intent)') ||
      !exactlyOnce(settlement, 'val request = custody.claimResult() ?: return') ||
      !exactlyOnce(settlement, 'if (resultCode != Activity.RESULT_OK)') ||
      !exactlyOnce(settlement, 'if (multiple != null) multiple.resolveMany(emptyList()) else request.reply.resolve(null)') ||
      !exactlyOnce(settlement, 'retainedScope().launch') ||
      !exactlyOnce(settlement, 'if (custody.retire(request)) request.reply.resolve(uri.toString())') ||
      !exactlyOnce(settlement, 'if (custody.retire(request)) request.reply.resolve(uri.toString(), name)') ||
      !exactlyOnce(owner, 'custody.abandon()?.reply?.reject("The backup picker window closed")')) {
    fail('A17 backup picker must keep the result and delayed metadata with the same single reply');
  }
  if (compact(kotlinFnBody(native, 'pickBackupFile')) !== compact(`{
    if (!isCurrentAndResumed()) {
      reply.reject("The backup picker needs an active Polaris window")
      return
    }
    backup.launch(defaultName, reply, startBackup)
  }`)) fail('A17 backup picker must reject a stale/inactive owner before launch');
}

// A18: The two existing lifecycle registrations must keep the one Rust
// process channel and exact Kotlin delivery owner, independent of that transport.
{
  const dir = join(KOTLIN_SRC, 'com/polaris2/app/vpn');
  const read = (file) => stripComments(readFileSync(join(dir, file), 'utf8'));
  const plugin = read('PolarisVpnPlugin.kt');
  const neutral = read('AndroidLifecycleSink.kt');
  const lifecycleWire = read('NativeLifecycleWire.kt');
  const owner = read('VpnBridge.kt');
  const rust = stripComments(readFileSync(join(RUST_SRC, 'runtime/proxy/android_bridge.rs'), 'utf8'));
  const receiptOwner = stripComments(readFileSync(
    join(RUST_SRC, 'runtime/proxy/android_bridge/lifecycle_observation.rs'), 'utf8'));
  const follow = stripComments(readFileSync(
    join(RUST_SRC, 'runtime/proxy/android_bridge/lifecycle_effects.rs'), 'utf8'));
  const compact = (code) => (code ?? '').replace(/\s+/g, '');
  if (!neutral.includes('internal fun interface AndroidLifecycleSink') ||
      /app\.tauri|\b(?:Channel|JSObject|Invoke)\b/.test(neutral) ||
      /\b(?:Channel|sendObject)\b/.test(owner) ||
      !owner.includes('private var systemStatusEvents: AndroidLifecycleSink? = null') ||
      !owner.includes('val lifecycleEvents: AndroidLifecycleSink? = null,')) {
    fail('A18 lifecycle owner must hold only a transport-neutral sink');
  }
  if ((plugin.match(/activity\.lifecycleSink\(\)/g) ?? []).length !== 2 ||
      !compact(kotlinFnBody(plugin, 'start')).includes('nativeTicket,lifecycleEvents)') ||
      !compact(kotlinFnBody(plugin, 'systemStartStatus'))
        .includes('VpnBridge.systemStartObservationWithEvents(activity.lifecycleSink())') ||
      compact(kotlinFnBody(owner, 'systemStartObservationWithEvents')) !==
        '{systemStatusEvents=eventsdeliverRouting()returnsystemStartObservationLocked()}' ||
      !compact(kotlinFnBody(plugin, 'start')).includes('vallifecycleEvents=activity.lifecycleSink()') ||
      !compact(nativeActivityKotlin).includes('privatevalprocessLifecycleSink=nativeLifecycleSink(::nativeLifecycleChannelData)') ||
      !compact(nativeActivityKotlin).includes('funlifecycleSink():AndroidLifecycleSink=processLifecycleSink') ||
      /tauri::ipc::Channel|lifecycle_events:/.test(rust)) {
    fail('A18 system status and explicit Start must share the single native process sink');
  }
  if ((receiptOwner.match(/static PROCESS_OBSERVATION: OnceLock<Mutex<Observation>>/g) ?? []).length !== 1 ||
      /tauri::|PluginHandle|AppHandle/.test(receiptOwner) ||
      /OnceLock<Mutex<Observation>>|serde_json::from_str::<LifecycleEvent>/.test(rust) ||
      (rust.match(/lifecycle_observation::process_observation\(\)/g) ?? []).length !== 9 ||
      !compact(receiptOwner).includes('event_effect(json,process_observation())') ||
      !compact(rust).includes('matchreceive_process_event(json){LifecycleEffect::FollowSystemAndInvalidate=>{') ||
      /\b(?:PluginHandle|set_quick_mode)\b/.test(rust) ||
      !compact(rust).includes('LifecycleEffect::SetRouting(mode)=>{letnative=crate::android_ui::published_runtime().zip(crate::android_ui::native_executor());ifletSome((runtime,executor))=native{executor.spawn(settle_widget_routing(') ||
      !/config_update_runtime_mode\(runtime,requested,?\)\.await;matches!\(/.test(compact(rust)) ||
      !compact(rust).includes('},refresh_quick_controls,));')) {
    fail('A18 the single Rust observation must receive every lifecycle receipt without owning host effects');
  }
  if (/tauri::|PluginHandle|AppHandle|\.spawn\(|\.start\(|\.stop\(/.test(follow) ||
      !compact(follow).includes('fnnew(proxy:Arc<ProxyRuntime>)->Self{Self(proxy)}') ||
      !compact(follow).includes('work:Option<FollowSystemWork>') ||
      !compact(follow).includes('enqueue(work);}invalidate();') ||
      !compact(follow).includes('self.0.adopt_system_core().await;') ||
      !compact(rust).includes('android_product_init::published_proxy().map(FollowSystemWork::new);follow_system_and_invalidate(') ||
      /fn visit_tauri_runtime|with_published_runtime/.test(rust) ||
      !compact(rust).includes('work,|follow|{ifletSome(executor)=crate::android_ui::native_executor(){executor.spawn(follow.run());}},publish_status_invalidation,') ||
      !compact(rust).includes('fnpublish_status_invalidation(){#[cfg(target_os="android")]crate::android_ui::signal_host();}') ||
      (rust.match(/follow_system_and_invalidate\(/g) ?? []).length !== 1) {
    fail('A18 follow must borrow the one published runtime, queue through the existing executor and invalidate immediately');
  }
  const widgetRouting = stripComments(readFileSync(
    join(RUST_SRC, 'runtime/proxy/android_bridge/widget_routing_effect.rs'), 'utf8'));
  if (/tauri::|PluginHandle|AppHandle|ProxyRuntime|ConfigManager|\.spawn\(|\.start\(|\.stop\(/.test(widgetRouting) ||
      !compact(widgetRouting).includes('let_saved=apply(requested).await;refresh(Some(requested));')) {
    fail('A18 widget routing must call the original authority, then refresh with the same intent regardless of outcome');
  }
  const adapter = compact(lifecycleWire);
  if (!adapter.includes('SystemStartChanged->JSONObject.quote("systemStartChanged")') ||
      !adapter.includes('SetRouting->JSONObject().put("setRouting",notice.mode).toString()') ||
      !adapter.includes('Terminal->JSONObject().put("runId",notice.target.runId)') ||
      !adapter.includes('.put("birthNonce",notice.target.birthNonce).put("state",notice.state.wireValue)') ||
      !adapter.includes('send(payload)') ||
      !compact(neutral).includes('Unavailable("unavailable"),Closed("closed"),') ||
      /import app\.tauri\.plugin\.Channel/.test(plugin) ||
      !compact(nativeAndroidRust).includes('android_bridge::receive_native_lifecycle_event(&json)') ||
      /mobile::send_channel_data/.test(nativeAndroidRust)) {
    fail('A18 native lifecycle adapter must preserve all three receipt envelopes through the existing Rust channel');
  }
  const terminal = compact(kotlinFnBody(owner, 'lifecycleDeliveryLocked'));
  const system = compact(kotlinFnBody(owner, 'systemStatusDeliveryLocked'));
  const routing = compact(kotlinFnBody(owner, 'deliverRouting'));
  if (!terminal.includes('if(systemAttempt===attempt)systemStatusEvents') ||
      !terminal.includes('current.runId!=attempt.runId||current.nativeTicket!=attempt.nativeTicket') ||
      !terminal.includes('MainKernelExactTarget(attempt.runId,attempt.birthNonce)') ||
      !terminal.includes('Handler(Looper.getMainLooper()).post{runCatching{sink.send(event)}') ||
      !system.includes('if(attempt==null||systemAttempt!==attempt)returnnull') ||
      !system.includes('Handler(Looper.getMainLooper()).post{runCatching{sink.send(AndroidLifecycleNotice.SystemStartChanged)}') ||
      !routing.includes('waitingRouting=nullHandler(Looper.getMainLooper()).post{runCatching{sink.send(AndroidLifecycleNotice.SetRouting(mode))}')) {
    fail('A18 queued lifecycle delivery must retain exact attempt, target identity, and main-looper ownership');
  }
}

// Actual Android Start/Reload input observations and acknowledgements remain product diagnostics.
{
  const box = stripComments(readFileSync(join(KOTLIN_SRC, 'com/polaris2/app/vpn/BoxService.kt'), 'utf8'));
  if ((box.match(/observeNativeInput\(attempt, server, config,/g) ?? []).length !== 2 ||
      !box.includes('Thread.holdsLock(attempt.operationLock)') || !box.includes('DebugAppliedInputs.witness.returned(token, current() && !attempt.revoked && MainKernelAttemptRegistry.isCurrent(attempt))')) fail('Actual Start/Reload JNI input observation or operationLock binding missing');
  const ack = box.indexOf('val accepted = VpnBridge.finishStart(null, attempt = attempt)');
  if (ack < 0 || box.indexOf('DebugAppliedInputs.witness.acknowledge(attempt, it, accepted)', ack) < ack) fail('Start witness must use actual finishStart acceptance');
  const stop = box.indexOf('state = ServiceState.Stopping');
  const seal = box.indexOf('DebugAppliedInputs.witness.seal(attempt)', stop);
  if (stop < 0 || seal < stop || seal > box.indexOf('attempt.revokeAndDetachTun()', stop)) fail('Stop must seal the exact input observer before native cleanup');
}

// A19: The native diagnostics command reads the loaded image after setup on its worker.
{
  const dir = join(KOTLIN_SRC, 'com/polaris2/app');
  const load = (file) => stripComments(readFileSync(join(dir, file), 'utf8'));
  const compact = (code) => (code ?? '').replace(/\s+/g, '');
  const plugin = load('vpn/PolarisVpnPlugin.kt');
  const command = compact(kotlinFnBody(plugin, 'tlsFingerprintCapabilities'));
  const setup = compact(load('vpn/LoadedLibboxIdentity.kt'));
  const application = compact(load('vpn/PolarisApplication.kt'));
  if (!command.startsWith('{Thread({try{PolarisApplication.readLoadedLibbox(read={library->') ||
      command.includes('applicationInfo.nativeLibraryDir') ||
      !command.includes('invoke.resolve(JSONObject().put("document",document?:org.json.JSONObject.NULL).put("binarySha256",before))') ||
      !application.includes(compact(`internal fun <T> readLoadedLibbox(read: (File) -> T): T =
        LoadedLibboxIdentity.readAfterSetup(
          setup = { ensureSetup() },
          read = { read(File(application.applicationInfo.nativeLibraryDir, "libbox.so").canonicalFile) },`)) ||
      !application.includes('super.attachBaseContext(base)instance=this') ||
      !command.endsWith('},"polaris-tls-capabilities").start()}') ||
      !setup.includes('setup()returnread()')) {
    fail('A19 loaded-core diagnostics must wait for setup, verify the loaded image and reply on the existing worker');
  }
}

// A20: The active Android window applies the shared orientation preference.
{
  const dir = join(KOTLIN_SRC, 'com/polaris2/app');
  const load = (file) => stripComments(readFileSync(join(dir, file), 'utf8'));
  const compact = (code) => (code ?? '').replace(/\s+/g, '');
  const activity = load('PolarisNativeActivity.kt');
  const host = load('AndroidWindowOrientation.kt');
  const plugin = load('vpn/PolarisVpnPlugin.kt');
  if (/app\.tauri|MainActivity/.test(host) || /\bMainActivity\b/.test(plugin) ||
      compact(kotlinFnBody(plugin, 'screenOrientation')) !== compact(`{
          val window = activity
          if (window.isFinishing || window.isDestroyed) {
              invoke.reject("The screen orientation preference needs an active Polaris window")
              return
          }
          val args = invoke.parseArgs(ScreenOrientationArgs::class.java)
          val enabled = window.screenOrientation(args.followScreenOrientation)
          invoke.resolve(JSONObject().apply { put("followScreenOrientation", enabled) })
      }`)) {
    fail('A20 orientation command must use the current compatible window, keeping the original active-window gate');
  }
  if (!compact(activity).includes('privatevalappearancebylazy{AndroidAppearancePreferences.open(this)}') ||
      !compact(activity).includes('privatevalorientationbylazy{AndroidWindowOrientation(this,appearance)}') ||
      !compact(activity).includes('overridefunscreenOrientation(enabled:Boolean?)=orientation.preference(enabled)') ||
      (activity.match(/orientation\.applyConfiguration\(/g) ?? []).length !== 3 ||
      !compact(activity).includes('orientation.applyConfiguration(newConfig,isInMultiWindowMode)') ||
      !compact(activity).includes('orientation.applyConfiguration(newConfig)') ||
      !compact(host).includes('preferences.getBoolean("followScreenOrientation",true)') ||
      !compact(host).includes('if(enabled==null||enabled==followScreenOrientation)returnfollowScreenOrientation') ||
      !compact(host).includes('preferences.edit().putBoolean("followScreenOrientation",enabled).apply()') ||
      !compact(host).includes('multiWindow||(Build.VERSION.SDK_INT>=Build.VERSION_CODES.BAKLAVA&&config.smallestScreenWidthDp>=600)') ||
      !compact(host).includes('if(adaptive||followScreenOrientation)ActivityInfo.SCREEN_ORIENTATION_USERelseActivityInfo.SCREEN_ORIENTATION_LOCKED') ||
      !compact(host).includes('if(activity.requestedOrientation!=request)activity.requestedOrientation=request')) {
    fail('A20 orientation must preserve its preferences, three lifecycle consumers, and adaptive layout policy');
  }
}

// A21: Keep the installed launcher alias and open exactly the original
// preference file. No new variant or manifest component may change its name silently.
{
  const android = join(ROOT, 'app/mobile/android');
  const dir = join(KOTLIN_SRC, 'com/polaris2/app');
  const load = (file) => stripComments(readFileSync(file, 'utf8'));
  const gradle = load(join(android, 'app/build.gradle.kts'));
  const flavors = load(join(android, 'buildSrc/src/main/java/com/polaris2/app/kotlin/RustPlugin.kt'));
  const manifests = collect(join(android, 'app/src'), 'AndroidManifest.xml');
  const manifest = readFileSync(join(android, 'app/src/main/AndroidManifest.xml'), 'utf8');
  const provider = load(join(dir, 'AndroidAppearancePreferences.kt')).replace(/\s+/g, '');
  const activity = load(join(dir, 'PolarisNativeActivity.kt')).replace(/\s+/g, '');
  const namespace = (gradle.match(/\bnamespace\s*=\s*"([^"]+)"/g) ?? []);
  const id = (gradle.match(/\bapplicationId\s*=\s*"([^"]+)"/g) ?? []);
  const suffix = (gradle.match(/\bapplicationIdSuffix\s*=\s*"([^"]+)"/g) ?? []);
  if (namespace.length !== 1 || !/namespace\s*=\s*"com\.polaris2\.app"/.test(namespace[0]) ||
      id.length !== 1 || !/applicationId\s*=\s*"com\.polarisarch\.polaris"/.test(id[0]) ||
      suffix.length !== 1 || !/getByName\("debug"\)\s*\{\s*applicationIdSuffix\s*=\s*"\.debug"/.test(gradle) ||
      /\b(?:applicationId(?:Suffix)?|namespace)\b/.test(flavors) ||
      manifests.length !== 1 || !/<activity\s[^>]*android:name="\.PolarisNativeActivity"/.test(manifest) ||
      /<activity\s[^>]*android:name="\.MainActivity"/.test(manifest) ||
      !/<activity-alias\b[^>]*android:name="\.MainActivity"[^>]*android:targetActivity="\.PolarisNativeActivity"/.test(manifest)) {
    fail('A21 recheck legacy appearance preference identity when product IDs, ABI flavors, or the Activity manifest change');
  }
  if (!activity.includes('privatevalappearancebylazy{AndroidAppearancePreferences.open(this)}') ||
      activity.includes('getPreferences(') ||
      provider !== [
        'packagecom.polaris2.appimportandroid.content.Contextimportandroid.content.SharedPreferences',
        'internalobjectAndroidAppearancePreferences{privateconstvalLEGACY_ACTIVITY_CLASS="com.polaris2.app.MainActivity"',
        'funopen(context:Context):SharedPreferences=context.getSharedPreferences(legacyFileName(context.packageName),Context.MODE_PRIVATE)',
        'funlegacyFileName(packageName:String):String=LEGACY_ACTIVITY_CLASS.removePrefix("$packageName.")}',
      ].join('')) {
    fail('A21 the official Activity must open only the old private appearance preference file');
  }
}

// A23: Real service and the current UI adapter share one non-IPC start/stop owner.
{
  const dir = join(KOTLIN_SRC, 'com/polaris2/app/vpn');
  const read = (file) => stripComments(readFileSync(join(dir, file), 'utf8'));
  const bridge = read('VpnBridge.kt');
  const plugin = read('PolarisVpnPlugin.kt');
  const box = read('BoxService.kt');
  const compact = (code) => code.replace(/\s+/g, '');
  if (/app\.tauri|\b(?:Channel|JSObject|JSONObject|JSONArray|Invoke|NativeCommandRequest|PolarisVpnPlugin)\b/.test(bridge) ||
      !/internal object VpnBridge \{/.test(bridge) || /object VpnBridge/.test(plugin) ||
      /\bPolarisVpnPlugin\b/.test(box) ||
      !box.includes('VpnBridge.finishStart(null, attempt = attempt)') ||
      !box.includes('VpnBridge.takeFinishStop(')) {
    fail('A23 official service must use the single Kotlin bridge without Tauri IPC types');
  }
  if (!compact(kotlinFnBody(plugin, 'start')).includes(
      'nativeTicket,lifecycleEvents),invoke.startReply()))') ||
      !compact(kotlinFnBody(plugin, 'stop')).includes('VpnBridge.beginStop(invoke.stopReply())') ||
      !compact(kotlinFnBody(plugin, 'legacyDrainStatus')).includes(
        'invoke.resolve(drainObservationWire(LegacySystemStartFence.observe(id)))') ||
      !bridge.includes('internal const val ANDROID_CORE_START_FAILED = "STARTUP_FAILED"') ||
      !bridge.includes('internal const val ANDROID_CORE_ADMISSION_CLOSED = "ANDROID_NATIVE_ADMISSION_CLOSED"') ||
      !bridge.includes('internal const val ANDROID_CORE_STOP_FAILED = "ANDROID_CORE_STOP_FAILED"') ||
      !bridge.includes('private var pendingStart: AndroidStartReply? = null') ||
      !bridge.includes('private var pendingStop: AndroidStopReply? = null')) {
    fail('A23 the current command adapter must still acknowledge through the real service owner');
  }
  const finishStart = compact(kotlinFnBody(bridge, 'finishStart'));
  if (!finishStart.includes('StartSettlement(pending,currentRequest,failed,systemAttempt!=null)}val(reply,startRequest,failure,wasSystemStarted)=settlement') ||
      !finishStart.includes('reply.complete(AndroidStartOutcome.Ready(MainKernelExactTarget(attempt.runId,attempt.birthNonce),startRequest.configDigest,startRequest.claim,attempt.currentTunScope(),))') ||
      !finishStart.includes('if(delivered.isFailure){synchronized(this){if(request===startRequest)running=false}') ||
      !compact(bridge).includes('valstopReply=pendingStoppendingStop=nullstopping=falsevalstartReply=pendingStart') ||
      !compact(bridge).includes('terminal.forEach{it()}runCatching{startReply?.complete(')) {
    fail('A23 bridge must detach before delivering, preserve exact attempt identity, and fail closed when delivery fails');
  }
}

// A22: The formal Application JNI belongs to the product Cargo cdylib.
{
  const product = join(ROOT, 'app');
  const android = join(product, 'mobile/android');
  const buildSrc = join(android, 'buildSrc/src/main/java/com/polaris2/app/kotlin');
  const load = (file) => stripComments(readFileSync(file, 'utf8'));
  const cargo = load(join(product, 'Cargo.toml'));
  const gradle = load(join(android, 'app/build.gradle.kts'));
  const androidSettings = load(join(android, 'settings.gradle'));
  const plugin = load(join(buildSrc, 'RustPlugin.kt'));
  const task = load(join(buildSrc, 'BuildTask.kt'));
  const manifestInput = load(join(buildSrc, 'AndroidProductManifest.kt'));
  const library = load(join(buildSrc, 'AndroidProductLibrary.kt'));
  const tls = load(join(KOTLIN_SRC, 'com/polaris2/app/PolarisTls.kt'));
  const rustTls = load(join(RUST_SRC, 'android_tls.rs'));
  const namespace = /^[ \t]*namespace[ \t]*=[ \t]*"([^"]+)"[ \t]*$/m.exec(gradle)?.[1];
  const packagePrefix = namespace?.replaceAll('.', '_');
  const native = load(join(KOTLIN_SRC, 'com/polaris2/app/PolarisNativeActivity.kt'));
  const rustNative = load(join(RUST_SRC, 'android_ui.rs'));
  const replies = load(join(RUST_SRC, 'android_ui/reply.rs'));
  const launcher = load(join(ROOT, 'scripts/build-android-apk.mjs'));
  const activityEntries = [
    'nativeChanged', 'nativeBack', 'nativeAccessibilityCurrent', 'nativeAccessibilityAction',
    'nativeLastWindowClosed', 'nativeWindowCommandResult', 'nativeLifecycleChannelData', 'nativeOptionalAlertsEnabled',
  ];
  const expectedExports = [
    'ANativeActivity_onCreate',
    ...activityEntries.map((name) => `Java_${packagePrefix}_PolarisNativeActivity_${name}`),
    'Java_com_polaris2_app_PolarisTls_initPlatformVerifier',
  ];
  const exportList = /\bprivate\s+val\s+requiredNativeExports\s*=\s*listOf\(([^)]*)\)/.exec(library)?.[1] ?? '';
  const actualExports = exportList.split(',').map((entry) => entry.trim()).filter(Boolean);
  const compact = (code) => code.replace(/\s+/g, '');
  if (!/\[lib\]\s*name\s*=\s*"polaris_lib"\s*crate-type\s*=\s*\[[^\]]*"cdylib"/.test(cargo) ||
      !gradle.includes('id("rust")') || !/rust\s*\{\s*rootDirRel = "\.\.\/\.\.\/\.\.\/"/.test(gradle) ||
      !compact(plugin).includes(compact(`val targetArch = archList.getOrNull(targetPair.index)
        ?: throw GradleException("Android Rust target $targetName has no flavor")
      val variantOutput = AndroidProductLibrary.output(targetName, targetArch)
        ?: throw GradleException("Android Rust target $targetName does not produce flavor $targetArch")`)) ||
      !compact(plugin).includes('stage=layout.buildDirectory.dir(variantOutput.stagedJniDirectory(profile)).get().asFile') ||
      !compact(plugin).includes('sourceSets.getByName("main").jniLibs.directories.clear()') ||
      !compact(plugin).includes('valnativeLibraries=layout.buildDirectory.dir("generated/polarisJni/$profile").get().asFilesourceSets.getByName(profile).jniLibs.directories.add(nativeLibraries.path)') ||
      !compact(task).includes('commandLine("cargo","build","--locked","--package","polaris","--lib","--target",target,"--message-format=json-render-diagnostics")') ||
      !compact(task).includes('vallibrary=cargoLibrary(messages)requireNativeProductLibrary(ndk,library)stage.mkdirs()install(library,AndroidProductLibrary.FILE_NAME)install(cxx,cxx.name)') ||
      !compact(task).includes('message["reason"]!="compiler-artifact"') ||
      !compact(task).includes('target["name"]!="polaris_lib"') ||
      !compact(task).includes('ndkEnvironment.forEach{environment(it,ndk)}') ||
      !compact(plugin).includes('outputs.forEach{output->create(output.flavor){dimension="abi"ndk{abiFilters.add(output.abi)}}}') ||
      !(compact(library).includes('Output("aarch64","arm64","arm64-v8a","aarch64-linux-android")') &&
        compact(library).includes('Output("armv7","arm","armeabi-v7a","armv7-linux-androideabi",ndkTriple="arm-linux-androideabi",linkerTriple="armv7a-linux-androideabi")') &&
        compact(library).includes('Output("i686","x86","x86","i686-linux-android")') &&
        compact(library).includes('Output("x86_64","x86_64","x86_64","x86_64-linux-android")')) ||
      !compact(library).includes('outputs.singleOrNull{it.target==target&&it.flavor==flavor}') ||
      !library.includes('const val FILE_NAME = "libpolaris_lib.so"') ||
      !library.includes('"generated/polarisJni/$profile/$abi"') ||
      !plugin.includes('merge$targetArchCapitalized${profileCapitalized}JniLibFolders') ||
      !compact(task).includes('@get:InputFilevalproductManifest:Fileget()=File(moduleDir,"src/main/AndroidManifest.xml")') ||
      !/fun assemble\(\)\s*\{\s*try\s*\{\s*productManifest\.inputStream\(\)\.use\(AndroidProductManifest::requireNativeLauncher\)/.test(task) ||
      !compact(manifestInput).includes('singleOrNull{it.android("name")=="android.app.lib_name"}') ||
      !compact(manifestInput).includes('singleOrNull{it.android("name")==".PolarisNativeActivity"}') ||
      !task.includes('commandLine(ndkTool(ndk, "llvm-nm"), "-D", "--defined-only", "--extern-only", "--format=posix", library)') ||
      !compact(task).includes('AndroidProductLibrary.inspectNativeExports(symbols.toString())') ||
      !compact(task).includes('if(exports.missingTextEntries.isNotEmpty()){throwGradleException(') ||
      !compact(task).includes('if(exports.legacyActivityEntries.isNotEmpty()){throwGradleException(') ||
      actualExports.length !== expectedExports.length || !expectedExports.every((name) => actualExports.includes(`"${name}"`)) ||
      !compact(library).includes('returnNativeExports(missingTextEntries=requiredNativeExports.filter{exportKinds[it]!=listOf("T")},') ||
      !compact(native).includes('@KeepclassPolarisNativeActivity:NativeActivity()') ||
      !compact(rustNative).includes('#[unsafe(no_mangle)]fnandroid_main(app:AndroidApp)') ||
      /tauri\.settings\.gradle/.test(androidSettings) ||
      /tauri\.build\.gradle\.kts|androidx\.webkit/.test(gradle) ||
      !compact(launcher).includes("'./gradlew'") || !compact(launcher).includes("'gradlew.bat'") ||
      /android-studio-script|POLARIS_TAURI_CLI|ui\/node_modules/.test(task + launcher) ||
      !tls.includes('System.loadLibrary("polaris_lib")') ||
      !compact(native).includes('@JvmStaticprivateexternalfunnativeWindowCommandResult(id:Int,success:String?,error:String?)') ||
      !compact(native).includes('privateexternalfunnativeLastWindowClosed():Boolean') ||
      !compact(rustNative).includes('#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity","nativeLastWindowClosed")]') ||
      !compact(rustNative).includes('#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity","nativeWindowCommandResult")]') ||
      (rustNative.match(/\breply::invoke(?:::<[^>]+>+)?\(/g) ?? []).length !== 5 ||
      !compact(rustNative).includes('reply::complete(id,||{') ||
      !compact(replies).includes('letsender=PENDING.lock().unwrap().remove(&id);') ||
      /handlePluginResponse|handle_android_plugin_response/.test(rustNative) ||
      !compact(library).includes('it.startsWith("Java_app_tauri_")') ||
      /\brun_android_native_plugin\b/.test(rustNative) ||
      !compact(native).includes('@JvmStaticprivateexternalfunnativeLifecycleChannelData(data:String)') ||
      !compact(rustNative).includes('#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity","nativeLifecycleChannelData")]') ||
      !compact(native).includes('@JvmStaticprivateexternalfunnativeOptionalAlertsEnabled():Boolean') ||
      !compact(rustNative).includes('#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity","nativeOptionalAlertsEnabled")]') ||
      !compact(rustNative).includes('host.dispatch_vpn_settings(id)') ||
      !compact(native).includes('fundispatchBrowserUrl(id:Int,url:String)') ||
      !compact(rustNative).includes('jni_str!("dispatchBrowserUrl"),jni_sig!("(ILjava/lang/String;)V")') ||
      !compact(rustNative).includes('jni_str!("settingsReady"),jni_sig!("()Z")') ||
      !rustTls.includes('jni_mangle("com.polaris2.app.PolarisTls", "initPlatformVerifier")')) {
    fail('A22 recheck the product Cargo cdylib, Gradle ABI install path, and actual Activity/Application JNI exports');
  }
}

// A24: Confirmed native frames own system bars and privacy for the active Activity.
{
  const dir = join(KOTLIN_SRC, 'com/polaris2/app');
  const read = (file) => stripComments(readFileSync(join(dir, file), 'utf8'));
  const compact = (code) => (code ?? '').replace(/\s+/g, '');
  const env = read('AndroidUiEnvironment.kt');
  const main = read('PolarisNativeActivity.kt');
  const resume = compact(kotlinFnBody(main, 'onResume'));
  const pause = compact(kotlinFnBody(main, 'onPause'));
  const frame = compact(kotlinFnBody(main, 'onRenderedFrame'));
  const installer = resume.indexOf('installer?.onResume()');
  const ticket = resume.indexOf('currentPrivacyTicket=privacyResume.begin().legacySequence.toLong()');
  const bars = resume.indexOf('applyBarAppearance()');
  const paused = pause.indexOf('resumed=false');
  const invalidated = pause.indexOf('privacyResume.invalidate()');
  const retiredTicket = pause.indexOf('currentPrivacyTicket=privacyResume.legacySequence.toLong()');
  const installerPaused = pause.indexOf('installer?.onPause()');
  if (installer < 0 || ticket <= installer || bars <= ticket ||
      paused < 0 || invalidated <= paused || retiredTicket <= invalidated || installerPaused <= retiredTicket ||
      !frame.startsWith('{runOnUiThread{if(!isCurrentAndResumed()||ticket!=currentPrivacyTicket)return@runOnUiThread') ||
      !frame.includes('resolvedDark=darkapplyBarAppearance()') ||
      !compact(kotlinFnBody(main, 'applyBarAppearance')).includes(
        'AndroidUiEnvironment.applySystemBarAppearance(window,resolvedDark?:AndroidUiEnvironment.isResourceDark(resources.configuration.uiMode))') ||
      !compact(kotlinFnBody(main, 'onConfigurationChanged')).includes('applyBarAppearance()') ||
      compact(kotlinFnBody(env, 'applySystemBarAppearance')) !==
        '{valcontroller=WindowCompat.getInsetsController(window,window.decorView)controller.isAppearanceLightStatusBars=!darkcontroller.isAppearanceLightNavigationBars=!dark}') {
    fail('A24 only the current rendered theme may change system bars, with installer and privacy ordering preserved');
  }
}

// Preserve the normal transient speedtest cleanup bound after retiring fault injection.
{
  const sessions = stripComments(readFileSync(join(KOTLIN_SRC, 'com/polaris2/app/vpn/TransientSpeedtestSessions.kt'), 'utf8'));
  if (!sessions.includes('closeTimeoutMillis: Long = 8_000') ||
      !sessions.includes('previous.closed.get(closeTimeoutMillis, TimeUnit.MILLISECONDS)') ||
      !sessions.includes('Android 临时测速 cleanupUnknown：主核启动已拒绝')) fail('Existing 8-second speedtest main-admission path changed');
}

// ════════════════════════════════════════════════════════════════════════════
if (failures.length > 0) {
  console.error('✗ check-android-bridge：Rust ⇄ Kotlin 起停核桥契约不一致\n');
  for (const f of failures) console.error(`  · ${f}\n`);
  process.exit(1);
}
console.log(
  `✓ check-android-bridge：正式接收者 ${commandPackage}.${commandClass} ⇄ ${commandFileRelative} 接线校验通过；` +
    `${rustCommandNames.size} 个命令双向对拍通过 ` +
    `(${[...rustCommandNames].sort().join(', ')})；Kotlin 树内无第二份配置真值；` +
    `不经桥起核有配置来源（A13）；系统备份默认关且有运行期闸门（A14）；` +
    `数据面 ${rustChannels.size} 条 libbox 通道 ⇄ ${engineTopics.length} 条统计主题双向对拍通过 ` +
    `(${topicSource.map(([t, p]) => `${t}←${rustChannels.get(p)}`).join(', ')})`
);
