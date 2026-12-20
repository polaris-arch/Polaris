import { useEffect, useId, useRef, useState, type ComponentPropsWithoutRef, type ReactElement } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { MobileInfoPanel } from './MobileInfo';

/** A blocked operation becomes a button for its explanation, never for the operation itself. */
export function MobileActionReasonButton({
  label, reason, disabled, onClick, ...props
}: ComponentPropsWithoutRef<'button'> & {
  label: string;
  reason?: string | null;
}): ReactElement {
  const { t } = useTranslation();
  const trigger = useRef<HTMLButtonElement>(null);
  const dialogId = useId();
  const [showReason, setShowReason] = useState(false);
  const open = showReason && !!reason;
  useEffect(() => { if (!reason) setShowReason(false); }, [reason]);
  return <>
    <button {...props} ref={trigger} type="button" disabled={disabled}
      aria-label={label}
      data-disabled-reason={reason ? '' : undefined}
      aria-description={reason || props['aria-description']}
      aria-haspopup={reason ? 'dialog' : props['aria-haspopup']}
      aria-expanded={reason ? open : props['aria-expanded']}
      aria-controls={open ? dialogId : props['aria-controls']}
      onClick={(event) => {
        if (disabled) return;
        if (reason) {
          event.stopPropagation();
          setShowReason(true);
        } else {
          onClick?.(event);
        }
      }}
    />
    {open && reason && typeof document !== 'undefined' && createPortal(
      <MobileInfoPanel dialogId={dialogId} title={label} closeLabel={t('common.close')}
        restoreFocusTo={trigger} onClose={() => setShowReason(false)}><p>{reason}</p></MobileInfoPanel>,
      document.body,
    )}
  </>;
}
