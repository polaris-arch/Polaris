import { readInitialThemeSeed, resolveTheme, type ThemeInput } from '../components/layout/theme-state';

/**
 * 折算并**同步**写到 <html data-theme>。同步是关键：focus/show 时先同步校正、再异步 hydrate 拉真值，
 * 杜绝「先渲染旧主题再纠正」的闪烁。
 */
export function applyTrayTheme(uiTheme?: ThemeInput['uiTheme'] | null): void {
  document.documentElement.dataset.theme = resolveTheme({
    uiTheme: uiTheme === null ? 'system' : uiTheme,
    seed: readInitialThemeSeed(),
    systemDark: window.matchMedia('(prefers-color-scheme: dark)').matches,
  });
}
