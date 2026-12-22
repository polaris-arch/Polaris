/**
 * Close the gap between the boot-time pending read and the actual native event
 * subscription. This owns delivery order, not the Rust pending slot or the
 * window lifecycle. A screen name is not a request ID.
 */
export async function subscribeThenDrainTrayScreen(
  install: (onScreen: (screen: unknown) => void) => Promise<void>,
  applyScreen: (screen: unknown) => boolean,
  drainPending: (apply: boolean) => Promise<void>,
  shouldApplyBootstrap: () => boolean,
): Promise<void> {
  let handledLiveEvent = false;
  try {
    await install((screen) => {
      if (!applyScreen(screen)) return;
      handledLiveEvent = true;
      // The live event already delivered this intent. Keep the old clear-only read.
      void drainPending(false);
    });
  } catch {
    // Non-Tauri or rejected subscription: the existing pending getter still works if available.
  }
  // An event can be delivered before the subscription Promise resolves.
  // Its clear-only read already owns the slot; do not issue a second boot read.
  if (!handledLiveEvent) await drainPending(shouldApplyBootstrap());
}
