/** The same search row for the write-to-rule pickers; no selection semantics here. */
export function RuleTargetSearch({ query, onChange, label }: {
  query: string; onChange: (value: string) => void; label: string;
}) {
  return (
    <div className="pp-tools">
      <label
        className="input"
        style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '0 11px' }}
      >
        <svg
          viewBox="0 0 24 24"
          width={14}
          fill="none"
          stroke="currentColor"
          strokeWidth={1.8}
          style={{ color: 'hsl(var(--fg-faint))', flex: 'none' }}
        >
          <circle cx="11" cy="11" r="7" />
          <path d="M20 20l-3-3" />
        </svg>
        <input
          value={query}
          onChange={(e) => onChange(e.target.value)}
          placeholder={label}
          aria-label={label}
          style={{
            border: 0,
            background: 'none',
            outline: 'none',
            flex: 1,
            padding: '8px 0',
            font: 'inherit',
            color: 'inherit',
          }}
        />
      </label>
    </div>
  );
}
