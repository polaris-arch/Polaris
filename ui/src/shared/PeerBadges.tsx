import { useTranslation } from 'react-i18next';
import type { PeerCapability } from '@/components/dialogs/field-spec';
import './peer-badges.css';

const capabilityLabel = {
  exit: 'ts.exitAvailable',
  nonExit: 'ts.exitNotAdvertised',
  receive: 'taildrop.peerCanReceive',
  noReceive: 'taildrop.peerCannotReceive',
} as const;

/** Presence and the advertised capability are independent of whether a saved row is selectable. */
export function PeerBadges({ online, capability, compact }: { online: boolean; capability?: PeerCapability; compact?: boolean }) {
  const { t } = useTranslation();
  const presence = t(online ? 'ts.peerOnline' : 'ts.exitOffline');
  const role = capability && t(capabilityLabel[capability]);
  if (compact) return <> · {presence}{role && ` · ${role}`}</>;
  return (
    <span className="peer-badges">
      <span className={online ? 'online' : undefined}>{presence}</span>
      {capability && <span className={capability === 'exit' || capability === 'receive' ? 'capable' : undefined}>
        {role}
      </span>}
    </span>
  );
}
