/** Shared missing-resource warning. The action opens the catalogue, not a speculative resource. */
export function RuleResourceNotice({ id, text, label, onOpen }: {
  id: string;
  text: string;
  label: string;
  onOpen?: (keyboard: boolean) => void;
}) {
  return (
    <div className="rule-resource-notice" id={id}>
      <span>{text}</span>
      {onOpen && (
        <button type="button" className="rule-resource-link" aria-label={label} onClick={event => onOpen(event.detail === 0)}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}
            strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M7 17 17 7M9 7h8v8" />
          </svg>
        </button>
      )}
    </div>
  );
}
