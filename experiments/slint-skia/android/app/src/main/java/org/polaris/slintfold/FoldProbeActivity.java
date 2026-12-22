package org.polaris.slintfold;

import android.app.NativeActivity;
import android.content.res.Configuration;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.view.Display;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import androidx.core.graphics.Insets;
import androidx.core.util.Consumer;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.window.java.layout.WindowInfoTrackerCallbackAdapter;
import androidx.window.layout.DisplayFeature;
import androidx.window.layout.FoldingFeature;
import androidx.window.layout.WindowInfoTracker;
import androidx.window.layout.WindowLayoutInfo;
import androidx.window.layout.WindowMetricsCalculator;

import io.polarisarch.platform.geometry.FoldViewportProjection;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Objects;

/** Slint owns the content surface; this probe only reads Android window geometry.
 * It deliberately has no network, VPN, preferences or package-update entry points. */
public final class FoldProbeActivity extends NativeActivity {
    private static final int VERSION = 1, HEADER = 8, STRIDE = 5, MAX_FEATURES = 8;
    private static final int[] UNAVAILABLE = new int[0];
    private static final int PUBLICATION_VERSION = 2, PUBLICATION_HEADER = 5;

    static {
        // NativeActivity calls ANativeActivity_onCreate. Register the same
        // library with the class loader as well for our one narrow JNI signal.
        System.loadLibrary("polaris_slint_android_probe");
    }
    private static native void viewportChanged();

    private final ViewTreeObserver.OnPreDrawListener geometry = () -> {
        readWindow();
        return true;
    };
    private View nativeContent;
    private WindowInfoTrackerCallbackAdapter tracker;
    private Consumer<WindowLayoutInfo> subscriber;
    private List<DisplayFeature> features = Collections.emptyList();
    private int[] lastPayload = UNAVAILABLE;
    private volatile int[] snapshot = new int[PUBLICATION_HEADER];
    private boolean started, observed;
    private WindowStamp observedWindow;
    private long generation, publishedGeneration, publicationSequence;

    @Override public void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // AOSP installs its NativeContentView synchronously in super.onCreate.
        // Slint 1.19.1 posts a second child (its IME proxy) to this UI thread.
        // Capture the native view now, before that posted task can run.
        final ViewGroup container = findViewById(android.R.id.content);
        if (container != null && container.getChildCount() == 1) {
            nativeContent = container.getChildAt(0);
        }
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        tracker = new WindowInfoTrackerCallbackAdapter(WindowInfoTracker.getOrCreate(this));
    }

    @Override public void onStart() {
        super.onStart();
        started = true;
        final View decor = getWindow().getDecorView();
        // Observe traversal without replacing Slint's own inset or IME listeners.
        decor.getViewTreeObserver().addOnPreDrawListener(geometry);
        ViewCompat.requestApplyInsets(decor);
        readWindow();
    }

    @Override public void onStop() {
        started = false;
        final ViewTreeObserver observer = getWindow().getDecorView().getViewTreeObserver();
        if (observer.isAlive()) observer.removeOnPreDrawListener(geometry);
        retireSubscription();
        super.onStop();
    }

    @Override public void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        if (started) readWindow();
    }

    /** JNI-only getter: the observer epoch, publication sequence and v1 geometry
     * (or empty payload on invalidation) are one immutable, bounded publication. */
    public int[] readViewport() {
        return snapshot;
    }

    private void publishChanged(int[] next) {
        if (generation == publishedGeneration && Arrays.equals(next, lastPayload)) return;
        final long sequence = ++publicationSequence;
        final int[] published = new int[PUBLICATION_HEADER + next.length];
        published[0] = PUBLICATION_VERSION;
        published[1] = (int) (generation >>> 32);
        published[2] = (int) generation;
        published[3] = (int) (sequence >>> 32);
        published[4] = (int) sequence;
        System.arraycopy(next, 0, published, PUBLICATION_HEADER, next.length);
        lastPayload = next;
        publishedGeneration = generation;
        snapshot = published;
        viewportChanged();
    }

    private void retireSubscription() {
        generation++;
        if (subscriber != null) tracker.removeWindowLayoutInfoListener(subscriber);
        subscriber = null;
        observedWindow = null;
        observed = false;
        features = Collections.emptyList();
        publishChanged(UNAVAILABLE);
    }

    private void observe(WindowStamp window) {
        retireSubscription();
        observedWindow = window;
        final long epoch = generation;
        subscriber = info -> {
            if (!started || epoch != generation || !window.equals(windowStamp())) return;
            features = new ArrayList<>(info.getDisplayFeatures());
            observed = true;
            publish(window);
        };
        // Post to the actual Activity thread, including on API 26 where
        // Context.getMainExecutor() isn't available.
        tracker.addWindowLayoutInfoListener(this, command -> getWindow().getDecorView().post(command),
            subscriber);
    }

    private void readWindow() {
        if (!started) return;
        final WindowStamp window = windowStamp();
        if (!window.equals(observedWindow)) observe(window);
        if (observed) publish(window);
    }

    private WindowStamp windowStamp() {
        final Rect bounds = WindowMetricsCalculator.getOrCreate().computeCurrentWindowMetrics(this).getBounds();
        final Display display = getWindow().getDecorView().getDisplay();
        return new WindowStamp(bounds.left, bounds.top, bounds.width(), bounds.height(), display == null ? -1 : display.getDisplayId(),
            display == null ? -1 : display.getRotation(), isInMultiWindowMode());
    }

    private void publish(WindowStamp window) {
        final View decor = getWindow().getDecorView();
        // Measure the pre-captured native content, not Slint's added IME proxy
        // or the whole display. Their bounds need not match in multi-window.
        final View surface = nativeContent;
        final WindowInsetsCompat insets = ViewCompat.getRootWindowInsets(decor);
        if (surface == null || insets == null || !surface.isAttachedToWindow()
            || surface.getWidth() <= 0 || surface.getHeight() <= 0) {
            publishChanged(UNAVAILABLE);
            return;
        }
        final int width = surface.getWidth(), height = surface.getHeight();
        final int[] origin = new int[2];
        surface.getLocationInWindow(origin);
        // API 30+: query unconsumed bars/cutout from window metrics as Slint
        // itself does; root insets still supply IME visibility. On API 26–29
        // AndroidX infers IME via the legacy visible window, not animation data.
        final WindowInsetsCompat stableInsets = Build.VERSION.SDK_INT >= 30
            ? WindowInsetsCompat.toWindowInsetsCompat(getWindowManager().getCurrentWindowMetrics().getWindowInsets())
            : insets;
        final Insets avoid = Insets.max(stableInsets.getInsets(
            WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout()),
            insets.getInsets(WindowInsetsCompat.Type.ime()));
        // Project from the *window* safe rectangle into the *surface*. This
        // accounts for adjustResize and does not subtract an IME inset twice.
        final FoldViewportProjection.Rect frame = new FoldViewportProjection.Rect(0, 0, width, height);
        final FoldViewportProjection.Rect safe = FoldViewportProjection.safeFrameInSurface(
            new FoldViewportProjection.Rect(avoid.left, avoid.top, window.width - avoid.right, window.height - avoid.bottom),
            origin[0], origin[1], width, height);
        final int[] wire = new int[HEADER + MAX_FEATURES * STRIDE];
        wire[0] = VERSION;
        wire[1] = width;
        wire[2] = height;
        wire[3] = safe.left;
        wire[4] = safe.top;
        wire[5] = safe.right;
        wire[6] = safe.bottom;
        int n = 0;
        for (DisplayFeature feature : features) {
            if (!(feature instanceof FoldingFeature)) continue;
            final FoldingFeature fold = (FoldingFeature) feature;
            final Rect reported = fold.getBounds();
            FoldViewportProjection.Rect bounds = new FoldViewportProjection.Rect(
                reported.left, reported.top, reported.right, reported.bottom).relativeTo(origin[0], origin[1]);
            final boolean vertical = FoldingFeature.Orientation.VERTICAL.equals(fold.getOrientation());
            int mode = 0;
            if (FoldingFeature.OcclusionType.FULL.equals(fold.getOcclusionType())) {
                // A wholly off-surface occlusion is irrelevant to this renderer.
                if (!FoldViewportProjection.overlaps(bounds, frame)) continue;
                bounds = FoldViewportProjection.intersection(bounds, frame);
                mode = 1;
            } else {
                if (!FoldViewportProjection.touches(bounds, frame)) continue;
                bounds = FoldViewportProjection.clampEndpointsToSurface(bounds, width, height);
                if (fold.isSeparating() && vertical && bounds.top < bounds.bottom) {
                    final int crease = bounds.left + (bounds.width() / 2);
                    if (0 < crease && crease < width) {
                        bounds = new FoldViewportProjection.Rect(crease, bounds.top, crease, bounds.bottom);
                        mode = 2;
                    }
                } else if (fold.isSeparating() && !vertical && bounds.left < bounds.right) {
                    final int crease = bounds.top + (bounds.height() / 2);
                    if (0 < crease && crease < height) {
                        bounds = new FoldViewportProjection.Rect(bounds.left, crease, bounds.right, crease);
                        mode = 3;
                    }
                }
            }
            if (n == MAX_FEATURES) {
                // Do not silently drop a potential exclusion region.
                publishChanged(UNAVAILABLE);
                return;
            }
            final int next = HEADER + STRIDE * n++;
            wire[next] = mode;
            wire[next + 1] = bounds.left;
            wire[next + 2] = bounds.top;
            wire[next + 3] = bounds.right;
            wire[next + 4] = bounds.bottom;
        }
        wire[7] = n;
        publishChanged(Arrays.copyOf(wire, HEADER + STRIDE * n));
    }

    private static final class WindowStamp {
        final int left, top, width, height, display, rotation;
        final boolean multiWindow;

        WindowStamp(int left, int top, int width, int height, int display, int rotation, boolean multiWindow) {
            this.left = left;
            this.top = top;
            this.width = width;
            this.height = height;
            this.display = display;
            this.rotation = rotation;
            this.multiWindow = multiWindow;
        }

        @Override public boolean equals(Object other) {
            if (!(other instanceof WindowStamp)) return false;
            final WindowStamp r = (WindowStamp) other;
            return left == r.left && top == r.top && width == r.width && height == r.height
                && display == r.display && rotation == r.rotation && multiWindow == r.multiWindow;
        }

        @Override public int hashCode() { return Objects.hash(left, top, width, height, display, rotation, multiWindow); }
    }
}
