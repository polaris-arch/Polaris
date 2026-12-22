package io.polarisarch.platform.geometry;

/**
 * Physical-pixel fold/viewport projection shared by the product Android shell and
 * the Slint NativeActivity probe. No framework, UI policy, density or wire format.
 */
public final class FoldViewportProjection {
    private FoldViewportProjection() {}

    public static final class Rect {
        public final int left, top, right, bottom;

        public Rect(int left, int top, int right, int bottom) {
            this.left = left;
            this.top = top;
            this.right = right;
            this.bottom = bottom;
        }

        public int width() { return right - left; }
        public int height() { return bottom - top; }
        public boolean hasArea() { return left < right && top < bottom; }

        public Rect relativeTo(int x, int y) {
            return new Rect(left - x, top - y, right - x, bottom - y);
        }
    }

    /** Returns the edge intersection even when the rectangles do not overlap. */
    public static Rect intersection(Rect a, Rect b) {
        return new Rect(Math.max(a.left, b.left), Math.max(a.top, b.top),
            Math.min(a.right, b.right), Math.min(a.bottom, b.bottom));
    }

    /** Strict edge overlap only. Area validation, if needed, remains the caller's policy. */
    public static boolean overlaps(Rect a, Rect b) {
        return a.left < b.right && a.top < b.bottom && a.right > b.left && a.bottom > b.top;
    }

    /** Edge-touching is retained; the caller decides whether a line separates panes. */
    public static boolean touches(Rect a, Rect b) {
        return a.right >= b.left && a.left <= b.right && a.bottom >= b.top && a.top <= b.bottom;
    }

    public static Rect clampEndpointsToSurface(Rect rect, int width, int height) {
        return new Rect(clamp(rect.left, width), clamp(rect.top, height),
            clamp(rect.right, width), clamp(rect.bottom, height));
    }

    /** Convert already-observed insets into view-local safe bounds without applying IME twice. */
    public static Rect safeFrameInSurface(Rect windowSafeFrame, int originX, int originY, int width, int height) {
        final Rect r = clampEndpointsToSurface(windowSafeFrame.relativeTo(originX, originY), width, height);
        return new Rect(r.left, r.top, Math.max(r.left, r.right), Math.max(r.top, r.bottom));
    }

    private static int clamp(int value, int limit) {
        return Math.max(0, Math.min(value, limit));
    }
}
