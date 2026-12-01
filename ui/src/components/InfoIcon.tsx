/**
 * 全局信息提示原语。复杂说明统一收进 tooltip，避免每个页面各画一套 `i` 图标、
 * 各自遗漏键盘焦点或可访问名称。
 */
export function InfoIcon({
  tip,
  className = '',
  triggerLabel,
}: {
  tip: string;
  className?: string;
  /** Adds explicit activation for explanations that must also open on touch. */
  triggerLabel?: string;
}) {
  const Trigger = triggerLabel ? 'button' : 'span';
  return (
    <Trigger
      className={`info-i${className ? ` ${className}` : ''}`}
      type={triggerLabel ? 'button' : undefined}
      role={triggerLabel ? undefined : 'img'}
      tabIndex={triggerLabel ? undefined : 0}
      aria-label={triggerLabel ?? tip}
      data-tip={tip}
      data-tip-activate={triggerLabel ? '' : undefined}
    >
      <svg aria-hidden={triggerLabel ? true : undefined} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
        <circle cx="12" cy="12" r="9" />
        <path d="M12 11v5M12 8h.01" />
      </svg>
    </Trigger>
  );
}

export default InfoIcon;
