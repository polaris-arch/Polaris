import { useAppStore } from './app-store';

/** Legacy write commands have no runtime receipt. Announce only within the same running Core. */
export function configWriteFeedback(): () => boolean {
  const before = useAppStore.getState().proxyStatus;
  return () => {
    const current = useAppStore.getState().proxyStatus;
    return before?.running === true && current?.running === true
      && before.mainGeneration === current.mainGeneration && before.startTime === current.startTime;
  };
}
