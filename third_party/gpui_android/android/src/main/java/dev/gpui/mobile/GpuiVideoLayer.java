package dev.gpui.mobile;

import android.content.Context;
import android.graphics.Region;
import android.view.Gravity;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.widget.FrameLayout;

/**
 * The view that holds a video surface behind GPUI's window (Photon, A5).
 *
 * <p>The video is a plain {@link SurfaceView} at its default order: a surface of
 * its own that the system composes <em>under</em> the window's. GPUI draws the
 * window's surface itself (NativeActivity takes it from the view hierarchy) and
 * leaves the video's box transparent; Rust says where that box is
 * ({@code GpuiActivity.gpuiVideoPlace}) and is told when the surface comes,
 * changes and goes ({@code video_surface.rs}).</p>
 *
 * <p>One video view at a time. UI thread only.</p>
 */
final class GpuiVideoLayer extends FrameLayout {
    private static native void nativeSurfaceCreated(long view, Surface surface);
    private static native void nativeSurfaceChanged(long view, int width, int height);

    /** Returns once the surface's producer has let go of it, or after a bounded wait. */
    private static native void nativeSurfaceDestroyed(long view);

    private VideoView current;

    GpuiVideoLayer(Context context) {
        super(context);
        setFocusable(false);
        setDescendantFocusability(FOCUS_BLOCK_DESCENDANTS);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
    }

    /**
     * Not passed on. A SurfaceView behind its window asks the window to be left
     * out wherever only the video is (its "transparent region"), which the system
     * works out from the views above it. GPUI's UI is no view, so the region
     * would cover the video's whole box and the system would leave out the UI
     * GPUI draws there. The window is translucent already, so nothing is lost.
     */
    @Override
    public void requestTransparentRegion(View child) {}

    /** Nothing here is ever part of that region, whoever else asks for one. */
    @Override
    public boolean gatherTransparentRegion(Region region) {
        return true;
    }

    void place(long view, int left, int top, int width, int height) {
        if (current == null || current.view != view) {
            removeAllViews();
            current = new VideoView(getContext(), view);
            addView(current, box(left, top, width, height));
            return;
        }
        LayoutParams params = (LayoutParams) current.getLayoutParams();
        if (params.leftMargin != left || params.topMargin != top
                || params.width != width || params.height != height) {
            current.setLayoutParams(box(left, top, width, height));
        }
        if (current.getVisibility() != VISIBLE) {
            current.setVisibility(VISIBLE);
        }
    }

    void hide(long view) {
        if (current != null && current.view == view) {
            current.setVisibility(INVISIBLE);
        }
    }

    void remove(long view) {
        if (current != null && current.view == view) {
            removeAllViews();
            current = null;
        }
    }

    private static LayoutParams box(int left, int top, int width, int height) {
        // LEFT, not START: the box is in the surface's pixels in any language.
        LayoutParams params = new LayoutParams(width, height, Gravity.TOP | Gravity.LEFT);
        params.leftMargin = left;
        params.topMargin = top;
        return params;
    }

    private static final class VideoView extends SurfaceView implements SurfaceHolder.Callback {
        final long view;

        VideoView(Context context, long view) {
            super(context);
            this.view = view;
            setFocusable(false);
            getHolder().addCallback(this);
        }

        @Override
        public void surfaceCreated(SurfaceHolder holder) {
            nativeSurfaceCreated(view, holder.getSurface());
        }

        @Override
        public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
            nativeSurfaceChanged(view, width, height);
        }

        @Override
        public void surfaceDestroyed(SurfaceHolder holder) {
            nativeSurfaceDestroyed(view);
        }
    }
}
