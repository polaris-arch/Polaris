/**
 * 根级 ErrorBoundary —— C 类白屏（renderer 活着但 DOM 空）的渲染期防线。
 *
 * 定位：React 的渲染期抛错若无边界捕获，React 19 会**卸载整棵树** → `#root` 变空 → 纯背景色空窗，
 * 且不发任何平台事件（进程没死、页面加载成功），主进程侧只能靠 mount 健康门超时侦测。
 *
 * **必须挂在根**（`main.tsx` 里包住 `<App/>` 及其所有 provider），而非 App 返回值内部：
 * 挂在内部护不住 App 函数体的 hooks 与 provider 自身的 render 抛错 —— 而那些正是 C 类白屏的高发点
 * （上游 `A3` 实证：ErrorBoundary 挂在 `App.tsx` 返回的 JSX 里，等于没挂）。
 *
 * fallback 刻意不引 UI 组件与设计 token，避免和被保护的渲染树互相牵连；文案走 i18n，
 * 极早期 i18n 尚未 ready 时使用单语英文兜底，保证逃生门可读且不把双语硬编码带进成品 UI。
 */

import { Component } from 'react';
import type { ErrorInfo, ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { describeError } from '@/lib/renderer-recovery';
import { reportRendererReady } from '@/lib/renderer-ready';
import { recoveryText } from '@/i18n/recovery-text';
import { clearDismissables } from '@/mobile/back-stack';

interface Props {
  children: ReactNode;
  recoveryAction?: ReactNode;
}

interface State {
  error: Error | null;
}

/** 尽力上报，绝不因上报失败再抛（逃生门必须比它保护的东西更可靠）。 */
function reportSafely(cmd: string, args?: Record<string, unknown>): void {
  try {
    void invoke(cmd, args).catch(() => {});
  } catch {
    /* 非 Tauri 环境 / IPC 不可用：静默 —— 此处再抛就把兜底 UI 也搭进去了 */
  }
}

export default class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    // 转发到 Rust 日志：这条是排障的唯一线索来源（白屏时用户只能导出日志）。
    // 组件栈与调用栈同理：发行包里是压缩后的名字，只在开发模式附带。
    const componentStack = import.meta.env.DEV
      ? `\ncomponentStack:${info.componentStack ?? ''}`
      : '';
    reportSafely('renderer_log', {
      level: 'error',
      message: `ErrorBoundary render failure: ${describeError(error)}${componentStack}`,
    });
    // 被接住的那趟渲染是被丢弃的渲染：它在渲染期登记的返回栈层不会再有提交、也不会有卸载来摘。
    clearDismissables();
    // 首次挂载出错也会提交可交互的恢复页，此时不会调用 componentDidUpdate。
    reportRendererReady();
  }

  render(): ReactNode {
    if (!this.state.error) return this.props.children;
    return (
      <div
        style={{
          minHeight: '100vh',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          textAlign: 'center',
          padding: 24,
          boxSizing: 'border-box',
          background: '#0B0F14',
          color: '#E6EDF3',
          fontFamily: 'system-ui,-apple-system,"Segoe UI",Roboto,sans-serif',
        }}
      >
        <div style={{ maxWidth: 520 }}>
          <h1 style={{ fontSize: 18, fontWeight: 600, margin: '0 0 12px' }}>
            {recoveryText('title')}
          </h1>
          <p style={{ fontSize: 13, lineHeight: 1.6, color: '#9DA7B3', margin: '0 0 20px' }}>
            {recoveryText('body')}
          </p>
          <button
            type="button"
            onClick={() => window.location.reload()}
            style={{
              font: 'inherit',
              fontSize: 13,
              color: '#fff',
              background: '#2F81F7',
              border: 0,
              borderRadius: 8,
              padding: '9px 20px',
              cursor: 'pointer',
            }}
          >
            {recoveryText('reload')}
          </button>
          {this.props.recoveryAction}
        </div>
      </div>
    );
  }
}
