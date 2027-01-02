# 本地补丁 crate

根 `Cargo.toml` 的 `[patch.crates-io]` 指向这里的副本，用于消除重复依赖或修复尚未发布的平台问题。

副本取自 crates.io 发布包，版本号不变，已对照原 `Cargo.lock` 的校验值。移除了 `.cargo_vcs_info.json`、`Cargo.toml.orig`、`Cargo.lock` 和 `.github`。升级前核对表中的依赖要求和下文的平台改动。上游已覆盖本地改动，或工作区和独立构建都不再使用该依赖时，删除对应目录和 `[patch.crates-io]` 条目。

| crate@版本 | 改了什么 | 上游进展 | 何时可删 |
| --- | --- | --- | --- |
| i-slint-renderer-skia@1.19.1 | iOS 诊断模式读取当前 Metal 表面的 Skia 缓存统计和渲染线程成功合并遮罩的累计次数，沿用原缓存预算。Windows x64 托盘单独缩小 DX12 分配块，复用现有设备和命令队列。只取 Skia m157.2 的公开 D3D 类型头及其包含项、D3D12MA 169895d5 头文件，升级时与 skia-bindings 的 Skia 二进制同步。普通半透明控件组按子项绘制范围分配临时图层，包含阴影和变换。整窗遮罩淡入淡出时，在模糊图层上直接绘制底色，减少一次整窗复制。局部裁剪、嵌套图层和未启用模糊的遮罩沿用原合成路径。macOS 读取字体集合失败时，优先复用名称和字体头均匹配的系统字型，避免每种字重常驻一份完整字体。移除未使用的 scoped-tls-hkt，补入上游包遗漏的 [1 像素测试图](https://github.com/slint-ui/slint/blob/v1.19.1/tests/screenshots/cases/image/tiny-1x1.png)，仅测试引用 | [Slint 字体缓存](https://github.com/slint-ui/slint/blob/v1.19.1/internal/renderers/skia/font_cache.rs) 会把集合成员拆成独立字体 | 上游能读取 Metal 表面的缓存统计后，移除对应的只读方法。上游支持按内容分配透明图层或合并模糊遮罩时，复核移动首页、浮窗和局部重绘。上游可直接复用集合字型后，复核中文多字重与自定义字体回退。若上游可直接指定 D3D12MA 的首选块大小，复测 Windows 托盘后删除本地适配和小窗口提示。逐项移除对应补丁 |
| i-slint-core@1.19.1 | 允许小窗口在首次显示前向渲染器提示使用较小分配块。回植单指取消修复。双指接管时取消原按压，手势结束后不再为剩余手指合成点击。Windows 默认 DX12 设备最多预留 16,384 个非采样器绑定，减少托盘预热时的显存和内存占用。显式设备配置不变 | 单指取消见 [Slint #14876](https://github.com/slint-ui/slint/issues/14876) 和 [#14881](https://github.com/slint-ui/slint/pull/14881)。双指处理和 DX12 预留为本地修正 | 升级后分别复验系统取消、双指按下和缩放。若 wgpu 改为按需分配，或 Slint 可直接配置预留量，复核托盘首开与主窗唤回后移除对应补丁 |
| os_info@3.15.0 | nix 0.31 改 0.32，windows-sys 0.61 改 0.101，代码不用改 | stanislav-tkach/os_info#448、#450（未合并） | 3.15.0 之后首个允许 nix 0.32 和 windows-sys 0.101 的版本 |
| wreq-util@0.2.1 | brotli 8 改 9（连带 brotli-decompressor、alloc-* 合成一份），代码不用改 | 0x676e67/wreq-util#113 已合并，等 0.2.2 发布（#114） | wreq-util 0.2.2 |
| auto-launch@0.6.1 | dirs 6 改 7，Windows 上 windows-registry `>=0.5, <=0.6` 改 0.101，代码不用改 | 未见 | 0.6.1 之后首个依赖 dirs 7 和 windows-registry 0.101 的版本 |
| png@0.18.1 | 删掉没用到的 miniz_oxide 0.8 依赖（解码早已改用 fdeflate），与上游做法相同 | image-rs/image-png#710 已合并，未发版 | 0.18.1 之后的下一个版本 |
| petgraph@0.8.3 | hashbrown 0.15 改 0.17（foldhash 随之合成一份），代码不用改 | petgraph/petgraph#1091（请求发版，未关） | 0.8.3 之后首个依赖 hashbrown 0.17 的版本 |
| clang-sys@1.9.1 | libloading 0.8 改 0.9（构建期），代码不用改；`Cargo.toml` 另加 `[lints.rust]` 放行它自带的三类 rustc 警告（path 依赖不像 registry 依赖那样被 cap-lints，CI 的 clippy 步设了 `RUSTFLAGS=-D warnings`） | KyleMayes/clang-sys#211（未合并） | 1.9.1 之后首个依赖 libloading 0.9 的版本 |
| tonic@0.14.11 | base64 0.22 改 0.23，代码不用改 | 未见 | 0.14.11 之后首个依赖 base64 0.23 的版本 |
| tonic-build@0.14.11、tonic-prost-build@0.14.11 | prettyplease 0.2 改 0.3；prettyplease 0.3 吃 syn 3 的语法树，所以 syn 2 一并改 3 | grpc/grpc-rust#2908（未合并） | 两者 0.14.11 之后首个依赖 prettyplease 0.3 的版本 |
| bindgen@0.72.1 | itertools 0.13 改 0.15、shlex 1 改 2、syn 2 改 3（可选的 prettyplease 0.2 随之改 0.3，未启用）（构建期，经 btls-sys 0.5.6），代码不用改 | bindgen 0.73 已去掉 itertools；btls 已合并改用 bindgen 0.73（0x676e67/btls#195），未发版；为升 bindgen 0.73 另打 btls-sys 副本要带上约 30 MB 的 BoringSSL 源码，2026-12-07 决定等 btls 发版，不打副本 | btls-sys 0.5.6 之后首个依赖 bindgen 0.73 的版本 |
| mio@1.2.6 | windows-sys 0.61 改 0.101，代码不用改 | tokio-rs/mio#2061（未合并） | 1.2.6 之后首个允许 windows-sys 0.101 的版本 |
| socket2@0.6.7、tempfile@3.27.0 | windows-sys 上限 `<0.62` 改成 0.101，代码不用改 | rust-lang/socket2#696、Stebalien/tempfile#474（均未合并） | 各自之后首个允许 windows-sys 0.101 的版本 |
| rustls-platform-verifier@0.7.1 | windows-sys 改用 0.101。`ConfigVerifierExt` 保留默认提供方的自动选择，仅在该调用点标记 rustls 0.23.49 的弃用提示。 | 显式构造器要求调用者先提供后端，会改变未初始化时的原有行为。 | 上游支持 windows-sys 0.101 并处理默认构造器弃用时 |
| rfd@0.18.0、winreg@0.56.0 | windows-sys 0.61（或上限 0.61）改 0.101，代码不用改 | rfd、winreg 暂无对应上游变更记录 | 各自之后首个允许 windows-sys 0.101 的版本 |
| winapi-util@0.1.11 | windows-sys 上限 0.61 改 0.101，代码不用改；`Cargo.toml` 加 `[lints.rust]` 放行它自带的 unused_must_use 警告 | BurntSushi/winapi-util#31（未合并） | 0.1.11 之后首个允许 windows-sys 0.101 的版本 |
| ring@0.17.14 | getrandom 0.2 改 0.4（`src/rand.rs` 里 `getrandom::getrandom` 换成同义的 `getrandom::fill`，特性 `getrandom/js` 换成 0.4 的同名能力 `getrandom/wasm_js`）；windows-sys 0.52 改 0.101（只在 Windows ARM64 查 CPU 特性用），代码不用改 | 未见 | 0.17.14 之后首个依赖 getrandom 0.4 和 windows-sys 0.101 的版本 |
| ndk-sys@0.6.0+11769913 | jni-sys 0.3 改 0.4，代码不用改；`Cargo.toml` 另加 `[lints.rust]` 放行它自带的两类 rustc 警告 | rust-mobile/ndk#433（jni-sys 0.4 + jni 0.22，只改版本号，开着未合并）；ndk 0.9.0 是 2024-04 的版本 | 首个依赖 jni-sys 0.4 的版本 |
| ndk@0.9.0 | jni-sys 0.3 改 0.4、thiserror 1 改 2，可选的 jni 0.21 改 0.22（未启用）；`src/input_queue.rs` 改一处 `std::ptr::null_mut` 写法（它自己 `#![warn(unused_qualifications)]`，path 依赖下会报），`src/native_activity.rs` 改一段文档示例 | rust-mobile/ndk#433（jni-sys 0.4 + jni 0.22，只改版本号，开着未合并）；ndk 0.9.0 是 2024-04 的版本 | 首个依赖 jni-sys 0.4 的版本 |
| libloading@0.9.1 | Windows 段的 windows-link 0.2 改 0.101，代码不用改（windows-link 只提供 `link!` 宏）；Windows 段的 dev 依赖 windows-sys 0.61 不进本仓锁文件，没改。发行目标里它只是 btls-sys 构建期经 bindgen、clang-sys 用的宿主依赖，在 Linux 上交叉编译时不编译这段；但 `polaris-core-supervisor` 把它当 dev 依赖，在 Windows 上跑 clippy `--all-targets` 或测试时会编译这段；用独立小工程 `cargo xwin check --target x86_64-pc-windows-msvc` 和 Linux 本机 `cargo check` 编译过、都无警告 | 未见 | 0.9.1 之后首个允许 windows-link 0.101 的版本 |
| jni@0.22.5 | 只改 `Cargo.toml` 的 Windows 段：windows-link 0.100 改 0.101，代码不用改（windows-link 只提供 `link!` 宏）；Windows 段的 dev 依赖 windows-sys 0.61 不进本仓锁文件，没改；Android 上编译的部分与 crates.io 版逐字相同。本仓只在 Android 上用 jni，发行目标都不编译 Windows 段，只为锁文件里不留 windows-link 0.100；用独立小工程 `cargo xwin check --target x86_64-pc-windows-msvc` 编译过、无警告 | 未见 | 0.22.5 之后首个允许 windows-link 0.101 的版本 |
| gethostname@1.1.0 | windows-link 0.2 改 0.101，代码不用改 | 未见 | 1.1.0 之后首个依赖 windows-link 0.101 的版本 |
| parking_lot_core@0.9.12 | windows-link 0.2 改 0.101，代码不用改；`Cargo.toml` 加 `[lints.rust]` 放行它在 Windows 上自带的 deprecated 警告（`std::u32::MAX`）；Redox 上的 redox_syscall 0.5 改 0.10（发行目标都不编译，只为锁文件里不留旧版），代码不用改，用 `x86_64-unknown-redox` 编译过 | Amanieu/parking_lot#553（只改版本号，未合并）；redox_syscall 0.10 未见 PR（#522 想删掉 Redox 实现，已关闭） | 0.9.12 之后首个依赖 windows-link 0.101 和 redox_syscall 0.10 的版本 |
| errno@0.3.15 | windows-sys 上限 `<0.62` 改成 0.101（只在 Windows 段，发行目标的 Windows 图不编译这段依赖，只为锁文件里不留 windows-sys 0.61；用独立小工程 `cargo xwin check --target x86_64-pc-windows-msvc` 编译过），代码不用改 | lambda-fairy/rust-errno#136 已合并，未发版 | 0.3.15 之后的下一个版本 |
| gio-sys@0.22.11 | windows-sys 上限 `<=0.61` 改成 0.101（只在 Windows 段，发行目标的 Windows 图不编译这段依赖，只为锁文件里不留 windows-sys 0.61；用独立小工程 `cargo xwin check --target x86_64-pc-windows-msvc` 编译过），代码不用改 | 未见 | 0.22.11 之后首个允许 windows-sys 0.101 的版本 |
| uds_windows@1.2.1 | windows-sys 上限 `<0.62` 改成 0.101（整个 crate 只在 Windows 上用，发行目标都不编译它），代码不用改 | haraldh/rust_uds_windows#27（未合并） | 1.2.1 之后首个允许 windows-sys 0.101 的版本 |
| zruntime@0.2.5、zocket@0.2.1 | Windows 段的 windows-sys 0.61 改 0.101，源码不改。 | [zbus 6.8.0](https://crates.io/crates/zbus/6.8.0) 已独立采用 windows-sys 0.101；zruntime 和 zocket 仍要求 0.61。 | 各自之后首个允许 windows-sys 0.101 的版本 |
| redox_users@0.5.3 | libredox 0.1 改 0.2（发行目标都不编译它，只为锁文件里不留 libredox 0.1），代码不用改，用 `x86_64-unknown-redox` 编译过 | 未查（上游在 gitlab.redox-os.org） | 0.5.3 之后首个依赖 libredox 0.2 的版本 |
| reqwest@0.13.5 | wasm 段的 wasm-streams 0.5 改 0.7，代码不用改；发行目标都不编译这段，用 `wasm32-unknown-unknown` 编译过 | seanmonstar/reqwest#3103（未合并） | 0.13.5 之后首个依赖 wasm-streams 0.7 的版本 |
| derive_more-impl@2.1.1 | syn 2 升 3。构造泛型参数时直接指定枚举变体，类型路径带属性，函数指针使用 FnPtr 并从参数读类型。实现 crate 未显式启用 `full` 时，仅在共用工具模块允许 `dead_code`，避免把加法和乘法误当成启用了所有派生。 | JelteF/derive_more#567（未合并） | 上游依赖 syn 3 且支持本仓部分特性组合时 |
| jni-sys-macros@0.4.1 | syn 2 改 3，代码不用改 | jni-rs/jni-sys#56（未合并） | 0.4.1 之后首个依赖 syn 3 的版本 |
| num_enum_derive@0.7.6 | syn 2 改 3（dev 依赖同改），代码不用改 | illicitonion/num_enum#188（未合并） | 0.7.6 之后首个依赖 syn 3 的版本 |
| phf_macros@0.14.0 | syn 2 改 3，代码不用改 | 上游主干已改 syn 3，未发版 | 0.14.0 之后的下一个版本 |
| prost-derive@0.14.6 | syn 2 改 3，代码不用改 | 只有 Dependabot 的 tokio-rs/prost#1446（未合并） | 0.14.6 之后首个依赖 syn 3 的版本 |
| typed-builder-macro@0.23.2 | syn 2 改 3：`src/util.rs`、`src/field_info.rs` 构造 `TypeTuple`、`TypePath` 时补上空的 `attrs`；`src/struct_info.rs`、`src/mutator.rs` 等处用 `.into()` 转成 `Type`、`Pat`、`GenericParam` 的地方改成直接写变体；`TypeParam.default` 改成 `(=, 类型)` 二元组 | 只有 Dependabot 的 idanarye/rust-typed-builder#182（未合并） | 0.23.2 之后首个依赖 syn 3 的版本 |
| windows-implement@0.101.0、windows-interface@0.101.0 | syn 2 改 3，代码不用改 | 未见（windows-rs 主干仍是 syn 2） | 两者 0.101.0 之后首个依赖 syn 3 的版本 |

补丁包是 path 依赖，编译时不像 registry 依赖那样带 `--cap-lints allow`，CI 的 clippy 步又设了 `RUSTFLAGS=-D warnings`，所以凡是它们在某个目标上自带的 rustc 警告，都在各自 `Cargo.toml` 的 `[lints.rust]` 里按名放行：clang-sys（missing_abi、unexpected_cfgs、unused_imports）、png 与 os_info（dead_code）、auto-launch（unreachable_code）、winapi-util（unused_must_use）、rfd（unused_unsafe、deprecated，只在 macOS 上出现）、ring（mismatched_lifetime_syntaxes）、ndk-sys（suspicious_runtime_symbol_definitions、unexpected_cfgs）、parking_lot_core（deprecated，只在 Windows 上出现）。

## 自动检查

- 每次 CI（lint 的 Linux 腿）运行 `node scripts/check-dependency-policy.mjs`：每个发行目标同一 crate 只编译一个版本线（上游仍钉旧版的少数 crate 列在脚本的 `ALLOWED`，注明是谁钉的）；`Cargo.lock` 不得出现 `[[patch.unused]]`；这里每个副本与 crates.io 官方 `.crate`（校验和取自 crates.io 索引）逐文件比对，CRLF 按 LF 计，除上面说明的打包文件删除外，与官方不同的文件（含 `Cargo.toml`）必须逐个按内容登记在 `vendor/reviewed-changes.sha256`（CRLF 按 LF 计的 sha256）。新增或再次修改副本里的任何文件，门禁都会失败，复核改动后运行 `node scripts/check-dependency-policy.mjs --pin` 重新登记，登记文件的 diff 随提交一起审阅。
- 每周一 `.github/workflows/dependency-watch.yml` 运行 `--watch`：某个副本在同一版本线上有了新版就失败，提示重新复制或删掉补丁；`cargo audit` 扫描时把副本恢复成 crates.io 身份（cargo-audit 会跳过 path 包）；另跑 `pnpm audit`，并列出落后最新版的依赖。
