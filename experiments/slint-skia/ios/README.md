# UIKit / Slint Metal candidate

Owns a single UIKit scene window with native tabs, navigation, and page sheet. The Rust custom Platform supplies one Skia/Metal adapter per injected UIView. Swift C ABI forwards lifetime, scale/insets, display ticks and primary touches without reparenting a Winit window. Sample titles are isolated fixtures, not additional production translations.

The viewport contract carries a strictly increasing epoch over the bridge.
Missing, detached or zero-sized geometry retires the current renderer/input
epoch even when a later layout has identical dimensions. Input requires a
submission in the current epoch; Skia `Submitted` is not compositor/display
confirmation. Transient skipped/occluded/timeout outcomes are retried for at
most four display ticks per mount. Hard failure or the exhausted budget parks
that epoch; a changed geometry or reactivation may begin a new one.
Pure Rust state tests and the C header syntax check pass; UIKit native
compilation is not implied.

The first integration gate is an Apple Silicon iOS simulator build with Xcode 27.1, XcodeGen, and verified Rust iOS simulator toolchain. Build the Rust crate for aarch64-apple-ios-sim, generate the Xcode project from project.yml, pass the absolute Rust target debug directory as SLINT_PROBE_RUST_LIBDIR, and build with CODE_SIGNING_ALLOWED=NO. On hardware, use aarch64-apple-ios plus authorized development signing. No installation has taken place in this prototype.

Acceptance: UIKit tabs stay native, the embedded content is rendered by Slint, a pointer event triggers the real UIKit sheet, and both share the same UIWindowScene. Repeat with a real Duo posture change and verify its actual reserved regions, the original view identity, foreground/background, no stranded Metal work, first responder, IME, and VoiceOver. The original PacketTunnel and quick controls are untouched.

The probe captures only active UIKit reserved regions on iOS 27.1 or later from
its existing hosted-content layout. The epoch-checked Details callback passes
that same geometry to the UIKit sheet, reusing the production Swift placement
rule without an invented press location. No observed division keeps the native
default. This is an experimental UIKit presenter consumption, not a Slint
reserved-region layout input: the C ABI still passes only bounds, scale and
safe insets. IME and VoiceOver are not forwarded to the Slint platform yet.

Duo acceptance includes this negative case: begin touch in epoch A, detach or
enter zero-sized layout, return to identical bounds in epoch B, and deliver A's
late move/end. They must not open the native sheet. A fresh tap after B submits
must still open one sheet. Inspect actual display presentation separately.

### 中文回归验收

Swift 用 `String.utf8` 传递字节与长度；Rust 严格解码后再交给 Slint，不按字符数截断、
不替换无效序列。无头测试覆盖简繁中文、混排与边界；它不验证 Skia 能否找到中文字体。
真机要分别检查普通 iPhone、iPad / Duo 上的导航、当前连接、长节点名和待应用提示，
在默认与较大系统文字下确认没有乱码、缺字方框或裁切。如果 UTF-8 字节一致但仍缺字，
按字体覆盖与回退排查，不降级为替换字符。

仅验证当前探针 CTA 时，可在已获准并预装探针的模拟器上复用正式词条；以下命令本身不用于正式 App。每种语言
分别重启探针，在 Connections 标签查看 CTA 并点击一次，确认打开原 UIKit sheet；Home 始终用原英文，
没有参数的启动也仍显示原英文。语言参数不改变系统语言、窗口或应用配置。

```sh
# 仓库根目录；分别替换为 en-US、zh-CN、zh-TW。
label=$(node experiments/slint-skia/ios/tests/connection-label.mjs zh-CN)
xcrun simctl launch --terminate-running-process booted org.polaris.slintduoprobe \
  --probe-connections-label "$label"
```

Slint 自身的无障碍名称与绘制文本共用同一个 label。当前没有通往 UIKit VoiceOver 的适配，
因此检测到 Slint 节点不等于 VoiceOver 或设备字体回退已验证。
