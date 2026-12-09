import { useId, useState, type ReactNode } from 'react';
import { ReferenceLinkIcon, SortOrderIcon } from '@/components/Icons';
import type { LogLevel } from '@/contracts/types';
import { Choice, SegmentedTabs } from '../screens/rules/Primitives';
import { SheetRow, type SheetItem } from './ConnectionsView';
import '../screens/rules/rules-screen.css';
import './log-actions.css';

export type LogSource = 'all' | 'sing-box' | 'app';
const LOG_LEVELS = (['debug', 'info', 'warn', 'error', 'fatal'] as const)
  .map(id => ({ id, label: id.toUpperCase() }));
const TAB_CLASSES = { list: 'mc-seg', tab: 'mc-seg-item' };
type LogTab = 'view' | 'diagnostics' | 'output';

interface LogActionsProps {
  t: (key: string) => string;
  level: LogLevel;
  source: LogSource;
  levelBusy: boolean;
  levelDisabled: boolean;
  levelHint: string;
  onLevel: (level: LogLevel) => void;
  onSource: (source: LogSource) => void;
  follow: SheetItem;
  diagnostics: readonly SheetItem[];
  output: readonly SheetItem[];
  clear: SheetItem;
  legacy: readonly SheetItem[];
  outputStatus?: string;
}

function InlineChoice({ label, icon, hint, busy, disabled, children }: {
  label: string; icon: ReactNode; hint?: string; busy?: boolean; disabled?: boolean; children: ReactNode;
}) {
  const noteId = useId();
  return (
    <fieldset className="mc-log-choice" disabled={disabled} aria-busy={busy}
      aria-describedby={hint ? noteId : undefined}>
      <legend>{icon}<span>{label}</span></legend>
      {children}
      {hint && <p className="mc-sheet-item-sub" id={noteId} role={busy ? 'status' : undefined}>{hint}</p>}
    </fieldset>
  );
}

/** A single ActionSheet body. Tabs never create or dismiss a layer. */
export function LogActions(props: LogActionsProps) {
  const { t } = props;
  const [tab, setTab] = useState<LogTab>('view');
  const panel = useId();
  const tabs = [
    { id: 'view', label: t('mobileConnections.logs.viewTab') },
    { id: 'diagnostics', label: t('logs.dock.diagnostics') },
    { id: 'output', label: t('mobileConnections.logs.outputTab') },
  ] satisfies Array<{ id: LogTab; label: string }>;
  return (
    <div className="mc-log-actions" data-log-actions="">
      <SegmentedTabs items={tabs} active={tab} onSelect={setTab}
        label={t('mobileConnections.actions')} classes={TAB_CLASSES} panelId={panel} />
      <div role="tabpanel" id={panel} aria-labelledby={panel + '-' + tab} data-log-action-section={tab}>
        {tab === 'view' && <>
          <InlineChoice label={t('logs.currentLevel')} icon={<SortOrderIcon aria-hidden="true" />}
            hint={props.levelHint} busy={props.levelBusy} disabled={props.levelDisabled || props.levelBusy}>
            <Choice items={LOG_LEVELS} active={props.level} onSelect={props.onLevel} label={t('logs.levelAria')} />
          </InlineChoice>
          <InlineChoice label={t('logs.sourceLabel')} icon={<ReferenceLinkIcon />}>
            <Choice items={[
              { id: 'all', label: t('common.all') },
              { id: 'sing-box', label: 'sing-box' },
              { id: 'app', label: t('logs.sourceApp') },
            ]} active={props.source} onSelect={props.onSource} label={t('logs.sourceAria')} />
          </InlineChoice>
          <SheetRow item={props.follow} />
        </>}
        {tab === 'diagnostics' && props.diagnostics.map(item => <SheetRow key={item.id} item={item} />)}
        {tab === 'output' && <>
          {props.outputStatus && <p className="m-action-status" role="status">{props.outputStatus}</p>}
          {props.output.map(item => <SheetRow key={item.id} item={item} />)}
          <div className="mc-log-danger">
            <SheetRow item={props.clear} />
          </div>
          {props.legacy.length > 0 && <div className="mc-log-legacy">
            {props.legacy.map(item => <SheetRow key={item.id} item={item} />)}
          </div>}
        </>}
      </div>
    </div>
  );
}
