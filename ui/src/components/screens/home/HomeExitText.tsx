import { useCallback, useLayoutEffect, useRef } from "react";
import { cn } from "@/lib/utils";

/** Display full text in the accessibility tree; only animate a clipped field actually hovered. */
export function HomeExitText({ id, className, text, observeSize = true }: {
  id?: string; className?: string; text: string; observeSize?: boolean;
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const measure = useCallback(() => {
    const element = ref.current;
    const inner = element?.firstElementChild;
    if (!element || !inner) return;
    const overflow = Math.ceil(inner.getBoundingClientRect().width - element.clientWidth);
    const clipped = overflow > 1;
    element.toggleAttribute('data-exit-overflow', clipped);
    const direction = getComputedStyle(element).direction === 'rtl' ? 1 : -1;
    element.style.setProperty('--exit-text-shift', `${direction * overflow}px`);
    if (clipped && matchMedia('(prefers-reduced-motion: reduce)').matches) element.title = text;
    else element.removeAttribute('title');
  }, [text]);
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    if (!observeSize) {
      // A keyed row survives a name change. Only refresh or clear a previous hover measurement.
      if (!element.style.getPropertyValue('--exit-text-shift')) return;
      if (element.matches(':hover')) measure();
      else {
        element.removeAttribute('data-exit-overflow');
        element.style.removeProperty('--exit-text-shift');
        element.removeAttribute('title');
      }
      return;
    }
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [measure, observeSize]);
  return <span ref={ref} id={id} className={cn('home-exit-text', className)}
    onPointerEnter={measure}><span>{text}</span></span>;
}
