const TEXT_ENTRY = 'input, textarea, [contenteditable]';

/** Script focus after a tap or click stays without a ring until the next key press.
 * WebViews that do not focus tapped buttons would otherwise draw one on each opened or restored control. */
export function installPointerFocus(): () => void {
  const prototype = HTMLElement.prototype;
  const focus = prototype.focus;
  let pointer = false;
  const fromPointer = (): void => { pointer = true; };
  const fromKeyboard = (): void => { pointer = false; };
  document.addEventListener('pointerdown', fromPointer, true);
  document.addEventListener('keydown', fromKeyboard, true);
  prototype.focus = function (this: HTMLElement, options?: FocusOptions) {
    const quiet = pointer && options?.focusVisible === undefined && !this.matches(TEXT_ENTRY);
    focus.call(this, quiet ? { ...options, focusVisible: false } : options);
  };
  return () => {
    prototype.focus = focus;
    document.removeEventListener('pointerdown', fromPointer, true);
    document.removeEventListener('keydown', fromKeyboard, true);
  };
}
