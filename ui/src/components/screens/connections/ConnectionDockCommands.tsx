import { useContext, type ReactNode } from 'react';
import { FloatingActionDismiss } from '@/shared/FloatingActions';

export type ConnectionDockDismiss = () => void;

/** Connection and log submenus can finish their owning dock from a portal. */
export function ConnectionDockCommands({ children }: {
  children: (dismiss: ConnectionDockDismiss | null) => ReactNode;
}) {
  return <>{children(useContext(FloatingActionDismiss))}</>;
}
