# 本地补丁 crate

本仓依赖一律用最新版。下面这些上游 crate 的正式版还在要求旧版本的依赖，导致同一个 crate 被编译两份，所以根 `Cargo.toml` 的 `[patch.crates-io]` 把它们指到这里的副本。

副本取自 crates.io 发布包（核对过与原 `Cargo.lock` checksum 一致），版本号不变；只改依赖要求和编译所需的最少代码，删掉了 `.cargo_vcs_info.json`、`Cargo.toml.orig`、`Cargo.lock` 和 `.github`。上游发布了采用新依赖的版本后，删掉对应目录和 `[patch.crates-io]` 里那一行，再升级该 crate。

| crate@版本 | 改了什么 | 上游进展 | 何时可删 |
| --- | --- | --- | --- |
| tauri-plugin-notification@2.8.1 | `permissions/schemas/schema.json` 由构建脚本按 schemars 1 的格式重新生成；zbus 5 改 6（6 去掉了阻塞接口，`src/desktop.rs` 改成在 Tauri 运行时上调异步接口），notify-rust 要求提到 4.19 | tauri-apps/plugins-workspace#3792（未合并），`src/desktop.rs` 照搬该 PR | 2.8.1 之后首个依赖 zbus 6 的版本 |
| tauri-plugin-single-instance@2.5.5 | zbus 5.9 改 6，tokio 加 `rt-multi-thread`；`src/platform_impl/linux.rs` 照搬 PR；windows-sys 0.61 改 0.101，代码不用改 | tauri-apps/plugins-workspace#3759（未合并），只取了代码，没取文档 | 2.5.5 之后首个依赖 zbus 6 和 windows-sys 0.101 的版本 |
| os_info@3.15.0 | nix 0.31 改 0.32，windows-sys 0.61 改 0.101，代码不用改 | stanislav-tkach/os_info#448、#450（未合并） | 3.15.0 之后首个允许 nix 0.32 和 windows-sys 0.101 的版本 |
| wreq-util@0.2.1 | brotli 8 改 9（连带 brotli-decompressor、alloc-* 合成一份），代码不用改 | 0x676e67/wreq-util#113 已合并，等 0.2.2 发布（#114） | wreq-util 0.2.2 |
| auto-launch@0.6.1 | dirs 6 改 7，代码不用改 | 未见 | 0.6.1 之后首个依赖 dirs 7 的版本 |
| png@0.18.1 | 删掉没用到的 miniz_oxide 0.8 依赖（解码早已改用 fdeflate），与上游做法相同 | image-rs/image-png#710 已合并，未发版 | 0.18.1 之后的下一个版本 |
| petgraph@0.8.3 | hashbrown 0.15 改 0.17（foldhash 随之合成一份），代码不用改 | petgraph/petgraph#1091（请求发版，未关） | 0.8.3 之后首个依赖 hashbrown 0.17 的版本 |
| clang-sys@1.9.1 | libloading 0.8 改 0.9（构建期），代码不用改；`Cargo.toml` 另加 `[lints.rust]` 放行它自带的三类 rustc 警告（path 依赖不像 registry 依赖那样被 cap-lints，CI 的 clippy 步设了 `RUSTFLAGS=-D warnings`） | KyleMayes/clang-sys#211（未合并） | 1.9.1 之后首个依赖 libloading 0.9 的版本 |
| soup3-sys@0.9.0 | system-deps 7 改 9（构建期），代码不用改 | 未见 | 0.9.0 之后首个依赖 system-deps 9 的版本 |
| tonic@0.14.9 | base64 0.22 改 0.23，代码不用改 | 未见 | 0.14.9 之后首个依赖 base64 0.23 的版本 |
| tonic-build@0.14.9、tonic-prost-build@0.14.9 | prettyplease 0.2 改 0.3；prettyplease 0.3 吃 syn 3 的语法树，所以 syn 2 一并改 3 | grpc/grpc-rust#2908（未合并） | 两者 0.14.9 之后首个依赖 prettyplease 0.3 的版本 |
| swift-rs@1.0.9 | base64 0.21 改 0.23（只在 iOS 构建期用），代码不用改 | Brendonovich/swift-rs#72（去掉 base64，未合并） | 1.0.9 之后首个依赖 base64 0.23 或去掉 base64 的版本 |
| bindgen@0.72.1 | itertools 0.13 改 0.15、shlex 1 改 2（构建期，经 btls-sys 0.5.6），代码不用改 | bindgen 0.73 已去掉 itertools；btls 已合并改用 bindgen 0.73（0x676e67/btls#195），未发版 | btls-sys 0.5.6 之后首个依赖 bindgen 0.73 的版本 |
| tauri-plugin-opener@2.7.3 | 构建期 schemars 0.8 改 1，代码不用改（`permissions/schemas/schema.json` 由构建脚本按新格式重新生成）；zbus 5.9 改 6，Linux 上 `src/reveal_item_in_dir.rs` 从阻塞接口改成在 Tauri 运行时上调异步接口（写法同 notification 补丁），另加 tokio 依赖用于 `block_in_place` | tauri-apps/plugins-workspace#3716（issue，未见 opener 的 PR） | 2.7.3 之后首个依赖 zbus 6 和 schemars 1 的版本 |
| tokio@1.54.1 | windows-sys 0.61 改 0.101；0.101 把 Windows `BOOLEAN` 从 `bool` 改成 `u8`，`src/process/windows.rs` 里子进程等待回调的参数跟着改成 `u8` | tokio-rs/tokio#8850（未合并，它用 transmute 同时兼容两版，这里只要 0.101，直接改签名） | 1.54.1 之后首个允许 windows-sys 0.101 的版本 |
| mio@1.2.5 | windows-sys 0.61 改 0.101，代码不用改 | tokio-rs/mio#2061（未合并） | 1.2.5 之后首个允许 windows-sys 0.101 的版本 |
| socket2@0.6.5、tempfile@3.27.0、rustls-platform-verifier@0.7.1 | windows-sys 上限 `<0.62` 改成 0.101，代码不用改 | rust-lang/socket2#696、Stebalien/tempfile#474（均未合并）；rustls-platform-verifier 未见 | 各自之后首个允许 windows-sys 0.101 的版本 |
| muda@0.22.2、tray-icon@0.27.0、window-vibrancy@0.8.1、rfd@0.18.0、softbuffer@0.4.8、winreg@0.56.0 | windows-sys 0.61（或上限 0.61）改 0.101，代码不用改 | tauri-apps/muda#455、tauri-apps/tray-icon#412、tauri-apps/window-vibrancy#240（均未合并）；rfd、softbuffer、winreg 未见 | 各自之后首个允许 windows-sys 0.101 的版本 |
| winapi-util@0.1.11 | windows-sys 上限 0.61 改 0.101，代码不用改；`Cargo.toml` 加 `[lints.rust]` 放行它自带的 unused_must_use 警告 | BurntSushi/winapi-util#31（未合并） | 0.1.11 之后首个允许 windows-sys 0.101 的版本 |
| ring@0.17.14 | getrandom 0.2 改 0.4（`src/rand.rs` 里 `getrandom::getrandom` 换成同义的 `getrandom::fill`，特性 `getrandom/js` 换成 0.4 的同名能力 `getrandom/wasm_js`）；windows-sys 0.52 改 0.101（只在 Windows ARM64 查 CPU 特性用），代码不用改 | 未见 | 0.17.14 之后首个依赖 getrandom 0.4 和 windows-sys 0.101 的版本 |
| ndk-sys@0.6.0+11769913 | jni-sys 0.3 改 0.4，代码不用改；`Cargo.toml` 另加 `[lints.rust]` 放行它自带的两类 rustc 警告 | rust-mobile/ndk#433（jni-sys 0.4 + jni 0.22，只改版本号，开着未合并）；ndk 0.9.0 是 2024-04 的版本 | 首个依赖 jni-sys 0.4 的版本 |
| ndk@0.9.0 | jni-sys 0.3 改 0.4、thiserror 1 改 2，可选的 jni 0.21 改 0.22（未启用）；`src/input_queue.rs` 改一处 `std::ptr::null_mut` 写法（它自己 `#![warn(unused_qualifications)]`，path 依赖下会报），`src/native_activity.rs` 改一段文档示例 | rust-mobile/ndk#433（jni-sys 0.4 + jni 0.22，只改版本号，开着未合并）；ndk 0.9.0 是 2024-04 的版本 | 首个依赖 jni-sys 0.4 的版本 |
| tao@0.38.0 | Android 侧 jni 0.21 改 0.22：`src/platform_impl/android/mod.rs`、`src/platform_impl/android/ndk_glue.rs` 照搬 PR，另做三处保持原行为的改动：`JNIEnv` 作为 `EnvUnowned` 的别名导出（`android_fn!` 生成的函数签名用这个名字，这样 tao-macros 不用打补丁）；新建 Activity 与取窗口尺寸两处线程附着改用 `attach_current_thread_with_config`，异常照旧留在线程上不被吞掉，取窗口尺寸照旧是用完即分离的临时附着 | tauri-apps/tao#1456（jni 0.22.2，草稿，未在 Android 上跑过，已关闭未合并） | tao 首个依赖 jni 0.22 的版本 |
| wry@0.58.2 | Android 侧 jni 0.21 改 0.22：`src/android/binding.rs`、`src/android/main_pipe.rs`、`src/android/mod.rs` 照搬 PR，另做三处保持原行为的改动：主线程消息管道回调用 `onFirstActivityCreateWry` 时取到的 JavaVM（不依赖 `JavaVM::singleton`），附着时异常照旧留在线程上，不因被捕获而注销管道；按 WindowManager 找 Activity 时同样不吞异常；`onWebviewDestroy` 出错照旧 panic，不改成抛 Java 异常；jni 0.22 查找方法、字段、类失败时会清掉 Java 异常，`src/android/main_pipe.rs` 的 `rethrow_lookup_error` 把它重新抛回线程（主线程消息管道、WebView 创建钩子、取 cookie 三处），保持 0.21 当场崩溃、带方法名的表现，注销管道时打 error 日志；`Cargo.toml` 为此在 Android 上加 `log` 依赖，并在 `[lints.rust]` 放行它在 Linux 上自带的两类 rustc 警告 | tauri-apps/wry#1974（草稿，依赖 tao#1456，未在 Android 上跑过，已关闭未合并） | wry 首个依赖 jni 0.22 的版本 |
| tauri-runtime@2.13.0 | Android 侧 jni 0.21 改 0.22：`src/lib.rs`、`src/webview.rs` 里 trait 签名和 `CreationContext` 的 `JNIEnv` 换成 `Env` | 只有 Renovate 的 tauri-apps/tauri#14974（只改版本号，已关闭）；PR 未见 | tauri-runtime 首个依赖 jni 0.22 的版本 |
| tauri-runtime-wry@2.13.0 | Android 侧 jni 0.21 改 0.22：`src/lib.rs` 里 `JNIEnv` 换成 `Env` | 只有 Renovate 的 tauri-apps/tauri#14974（只改版本号，已关闭）；PR 未见 | tauri-runtime-wry 首个依赖 jni 0.22 的版本 |
| tauri@2.13.0 | getrandom 0.3 改 0.4（只改 `Cargo.toml`，`getrandom::fill` 与错误类型同名同签名，上游 tauri-apps/tauri#16602 同改）；Android 侧 jni 0.21 改 0.22（`src/app.rs`、`src/manager/webview.rs`、`src/plugin/mobile.rs`、`src/test/mock_runtime.rs`、`src/webview/mod.rs`）：`JNIEnv` 换成 `Env`；方法名和签名改用 `jni_str!`/`jni_sig!`；`handle_android_plugin_response`、`send_channel_data` 改收 `EnvUnowned`，在 `with_env_no_catch` 里跑原逻辑（panic 照旧在本地方法边界中止进程） | 只有 Renovate 的 tauri-apps/tauri#14974（只改版本号，已关闭）；PR 未见 | tauri 首个依赖 jni 0.22 的版本 |
| tauri-utils@2.11.0 | schemars 0.8 改 1（特性 `url` 改 `url2`）：手写的 `JsonSchema` 实现与 ACL schema 拼装（`src/acl/schema.rs`、`src/acl/manifest.rs`、`src/acl/capability.rs`、`src/acl/identifier.rs`、`src/acl/build.rs`、`src/config.rs`、`src/config_v1/mod.rs`）照搬 feat/cef 分支的 tauri-apps/tauri#14953；`src/url.rs` 两处同样改写；`validate(regex(pattern = …))` 改成 1.x 认的 `schemars(regex(pattern = …))`，`config.rs` 的 Hostname 测试跟着改读法。三处与上游不同：沿用 1.x 默认的 draft 2020-12（`$defs`），不取 feat/cef 后来的 draft-07 回退（2967cf209 只改了生成设置，`$defs` 路径没跟着改，权限标识与 PermissionKind 不再写进 schema）；保留 2.11.0 把 `\r\n` 换成 `\n` 的两行；Color 的子 schema 另删掉 `$schema` | tauri-apps/tauri#14953 已合入 feat/cef（未进 2.x 正式版），单独的迁移 PR tauri-apps/tauri#13662 已关闭 | tauri-utils 首个依赖 schemars 1 的正式版 |
| tauri-plugin@2.8.0 | schemars 0.8 改 1，`src/build/mod.rs` 里作用域 schema 的类型从 `RootSchema` 改成 `Schema`（照搬 tauri-apps/tauri#14953） | 同 tauri-utils | tauri-plugin 首个依赖 schemars 1 的正式版 |
| tauri-plugin-fs@2.8.0 | 构建期 schemars 0.8 改 1，代码不用改；`permissions/schemas/schema.json` 是构建脚本按新格式重新生成的 | plugins-workspace v2 仍是 0.8，Renovate 的 tauri-apps/plugins-workspace#3322 已关闭 | 2.8.0 之后首个依赖 schemars 1 的版本 |

tauri-plugin 的构建辅助会把插件的 `permissions/schemas/schema.json` 写回插件源码目录（内容不变则不写），所以插件副本里的这份文件要与本仓 tauri-utils 生成的格式一致，和别的改动一样登记；registry 里的插件也会被就地重写，不影响编译结果。

补丁包是 path 依赖，编译时不像 registry 依赖那样带 `--cap-lints allow`，CI 的 clippy 步又设了 `RUSTFLAGS=-D warnings`，所以凡是它们在某个目标上自带的 rustc 警告，都在各自 `Cargo.toml` 的 `[lints.rust]` 里按名放行：clang-sys（missing_abi、unexpected_cfgs、unused_imports）、png 与 os_info（dead_code）、auto-launch（unreachable_code）、winapi-util（unused_must_use）、rfd（unused_unsafe、deprecated，只在 macOS 上出现）、tao（dead_code、deprecated，只在 macOS 上出现）、ring（mismatched_lifetime_syntaxes）、ndk-sys（suspicious_runtime_symbol_definitions、unexpected_cfgs）、wry（deprecated、unexpected_cfgs，Linux 的 webkit2gtk 代码）。

## 自动检查

- 每次 CI（lint 的 Linux 腿）运行 `node scripts/check-dependency-policy.mjs`：每个发行目标同一 crate 只编译一个版本线（上游仍钉旧版的少数 crate 列在脚本的 `ALLOWED`，注明是谁钉的）；`Cargo.lock` 不得出现 `[[patch.unused]]`；这里每个副本与 crates.io 官方 `.crate`（校验和取自 crates.io 索引）逐文件比对，CRLF 按 LF 计，除上面说明的打包文件删除外，与官方不同的文件（含 `Cargo.toml`）必须逐个按内容登记在 `vendor/reviewed-changes.sha256`（CRLF 按 LF 计的 sha256）。新增或再次修改副本里的任何文件，门禁都会失败，复核改动后运行 `node scripts/check-dependency-policy.mjs --pin` 重新登记，登记文件的 diff 随提交一起审阅。
- 每周一 `.github/workflows/dependency-watch.yml` 运行 `--watch`：某个副本在同一版本线上有了新版就失败，提示重新复制或删掉补丁；`cargo audit` 扫描时把副本恢复成 crates.io 身份（cargo-audit 会跳过 path 包）；另跑 `pnpm audit`，并列出落后最新版的依赖。
