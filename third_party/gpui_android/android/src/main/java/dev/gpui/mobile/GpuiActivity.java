package dev.gpui.mobile;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.ComponentName;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.ContentObserver;
import android.graphics.Color;
import android.graphics.Matrix;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.hardware.input.InputManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.text.Editable;
import android.text.TextUtils;
import android.util.Base64;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.CursorAnchorInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.view.inputmethod.SurroundingText;
import android.view.inputmethod.TextAttribute;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeProvider;
import android.widget.FrameLayout;

import java.io.File;
import java.io.IOException;
import java.security.KeyStore;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.Iterator;
import java.util.Map;
import java.util.concurrent.atomic.AtomicBoolean;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * NativeActivity host used by GPUI Android applications.
 *
 * <p>The small editor view supplies the InputConnection that NativeActivity
 * itself lacks, enabling full commit/composition callbacks for software IMEs.
 * Credential helpers keep encrypted payloads in app-private preferences and
 * the encryption key in AndroidKeyStore.</p>
 */
public class GpuiActivity extends NativeActivity {
    private static final String KEYSTORE = "AndroidKeyStore";
    private static final String CREDENTIAL_PREFS = "gpui_secure_credentials";
    private GpuiInputView inputView;
    private final AtomicBoolean accessibilityChangeScheduled = new AtomicBoolean();

    private static native boolean nativeIsInitialized();
    private static native void nativeOnDeepLink(String url);
    // Text input: text_input.rs keeps the input method's view of the field, by
    // connection number. Nothing of it is held here.
    private static native boolean nativeHasTextField();
    private static native long nativeOpenConnection(int[] options);
    private static native String nativeInitialText(long connection, int[] selection);
    private static native boolean nativeTextCursor(int[] selection);
    private static native void nativeSuspendTextInput();
    private static native void nativeKeyboardShown(boolean shown);
    private static native boolean nativeCommitText(long connection, String text, int cursor);
    private static native boolean nativeSetComposingText(long connection, String text, int cursor);
    private static native boolean nativeSetComposingRegion(long connection, int start, int end);
    private static native boolean nativeFinishComposingText(long connection);
    private static native boolean nativeDeleteSurroundingText(
            long connection, int before, int after, boolean codePoints);
    private static native boolean nativeReplaceText(
            long connection, int start, int end, String text, int cursor);
    private static native boolean nativeSetSelection(long connection, int start, int end);
    private static native int nativeSendKey(
            long connection, int device, int keyCode, boolean down, boolean repeat, int metaState,
            int unicode, int plain);
    private static native String nativeTextBeforeCursor(long connection, int length);
    private static native String nativeTextAfterCursor(long connection, int length);
    private static native String nativeSelectedText(long connection);
    private static native String nativeSurroundingText(
            long connection, int before, int after, int[] ranges);
    private static native String nativeAccessibilitySnapshot();
    private static native boolean nativeAccessibilityAction(long nodeId, int action);
    // Controllers and the mouse: raw_input.rs. Their events come through the
    // native input queue; only what that does not say is reported from here.
    private static native void nativeInputDevice(
            int id, String descriptor, int sources, int keyboardType, boolean faceButtons,
            int[] axes, float[] ranges);
    private static native void nativeInputDeviceGone(int id);
    private static native void nativePointerCapture(boolean held);

    private final InputManager.InputDeviceListener inputDevices =
            new InputManager.InputDeviceListener() {
                @Override
                public void onInputDeviceAdded(int deviceId) {
                    describeInputDevice(deviceId);
                }

                @Override
                public void onInputDeviceChanged(int deviceId) {
                    describeInputDevice(deviceId);
                }

                @Override
                public void onInputDeviceRemoved(int deviceId) {
                    nativeInputDeviceGone(deviceId);
                }
            };

    @Override
    protected void onCreate(Bundle state) {
        ensureNativeLibraryVisibleToJvm();
        // Before the native thread starts, so that the first frame follows them.
        reportSystemSettings();
        super.onCreate(state);
        // NativeActivity asks for RGB_565, an opaque window: the system would
        // ignore the alpha GPUI draws, and a video surface behind the window
        // (GpuiVideoLayer) would never show. Before the window is attached, so
        // its surface is made once, in this format; onWindowAttributesChanged
        // keeps it.
        getWindow().setFormat(PixelFormat.TRANSLUCENT);
        drawEdgeToEdge();
        inputView = new GpuiInputView(this);
        inputView.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
        FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT);
        params.gravity = Gravity.BOTTOM | Gravity.END;
        addContentView(inputView, params);
        followInputDevices();
        followSystemSettings();
        // A link opens once: not again when the system restores the activity, or
        // when it is reopened from Recents, which both hand over the old intent.
        boolean reopened = state != null
                || (getIntent() != null
                        && (getIntent().getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
                                != 0);
        if (!reopened) {
            dispatchDeepLink(getIntent());
        }
    }

    /**
     * Whether the software keyboard shows. Its user may close it, and only the
     * window's insets say so.
     */
    @SuppressWarnings("deprecation")
    private static boolean showsKeyboard(WindowInsets insets) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return insets.isVisible(WindowInsets.Type.ime());
        }
        // One inset for the bars and the keyboard together, and one for the bars.
        return insets.getSystemWindowInsetBottom() > insets.getStableInsetBottom();
    }

    /** Reports the input devices there are, then every one that comes, changes or goes. */
    private void followInputDevices() {
        InputManager manager = (InputManager) getSystemService(Context.INPUT_SERVICE);
        if (manager == null) {
            return;
        }
        // On this thread, whose looper the listener is called on too.
        manager.registerInputDeviceListener(inputDevices, null);
        for (int deviceId : manager.getInputDeviceIds()) {
            describeInputDevice(deviceId);
        }
    }

    @Override
    protected void onDestroy() {
        InputManager manager = (InputManager) getSystemService(Context.INPUT_SERVICE);
        if (manager != null) {
            manager.unregisterInputDeviceListener(inputDevices);
        }
        getContentResolver().unregisterContentObserver(systemSettings);
        super.onDestroy();
    }

    private static void describeInputDevice(int deviceId) {
        InputDevice device = InputDevice.getDevice(deviceId);
        if (device == null) {
            return;
        }
        int count = 0;
        int[] axes = new int[device.getMotionRanges().size()];
        float[] ranges = new float[axes.length * 3];
        for (InputDevice.MotionRange range : device.getMotionRanges()) {
            if (count < axes.length && range.isFromSource(InputDevice.SOURCE_JOYSTICK)) {
                axes[count] = range.getAxis();
                ranges[count * 3] = range.getMin();
                ranges[count * 3 + 1] = range.getMax();
                ranges[count * 3 + 2] = range.getFlat();
                count++;
            }
        }
        boolean faceButtons = device.hasKeys(android.view.KeyEvent.KEYCODE_BUTTON_A)[0];
        nativeInputDevice(deviceId, device.getDescriptor(), device.getSources(),
                device.getKeyboardType(), faceButtons,
                Arrays.copyOf(axes, count), Arrays.copyOf(ranges, count * 3));
    }

    /** Called by Rust: a captured mouse moves without its cursor. */
    public void gpuiSetPointerCapture(boolean on) {
        runOnUiThread(() -> {
            if (inputView == null) {
                return;
            }
            if (on) {
                inputView.requestPointerCapture();
            } else {
                inputView.releasePointerCapture();
            }
        });
    }

    @Override
    public void onPointerCaptureChanged(boolean hasCapture) {
        super.onPointerCaptureChanged(hasCapture);
        nativePointerCapture(hasCapture);
    }

    /**
     * Associate NativeActivity's library with this Java class loader.
     *
     * <p>NativeActivity loads {@code android.app.lib_name} through its native
     * glue. That is enough for {@code ANativeActivity_onCreate}, but Android's
     * Java JNI resolver does not associate that dlopen handle with this class
     * loader. Explicitly loading the same library is idempotent and makes the
     * input, accessibility, deep-link, and credential JNI entry points
     * resolvable before Android invokes them.</p>
     */
    private void ensureNativeLibraryVisibleToJvm() {
        try {
            ActivityInfo info = getPackageManager().getActivityInfo(
                    new ComponentName(this, getClass()), PackageManager.GET_META_DATA);
            String library = info.metaData == null
                    ? null
                    : info.metaData.getString("android.app.lib_name");
            if (library == null || library.isEmpty()) {
                throw new IllegalStateException(
                        "android.app.lib_name is required for GPUI NativeActivity hosts");
            }
            System.loadLibrary(library);
        } catch (PackageManager.NameNotFoundException error) {
            throw new IllegalStateException("Unable to resolve the GPUI activity metadata", error);
        }
    }

    @Override
    protected void onPause() {
        // On this thread, so that it comes before any connection opened when the
        // activity is back.
        nativeSuspendTextInput();
        super.onPause();
    }

    @Override
    protected void onResume() {
        super.onResume();
        applySystemBars();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            // Another window may have brought the bars back, or its own icons.
            applySystemBars();
        }
        if (hasFocus && inputView != null) {
            // onPause ended the connection, which Android may otherwise keep.
            inputView.restartInput();
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        dispatchDeepLink(intent);
    }

    private void dispatchDeepLink(Intent intent) {
        if (intent != null && intent.getDataString() != null) {
            nativeOnDeepLink(intent.getDataString());
        }
    }

    /**
     * Called by Rust when a text field has focus; safely moves focus and IME
     * operations to the UI thread. The connection opened here is the field's.
     */
    public void gpuiShowKeyboard() {
        runOnUiThread(() -> {
            if (!nativeHasTextField()) {
                // It lost focus before this ran, and gpuiHideKeyboard is next.
                return;
            }
            appAsksForKeyboard(true);
            inputView.setEditor(true);
            inputView.requestFocus();
            InputMethodManager manager = inputView.restartInput();
            if (manager != null) {
                manager.showSoftInput(inputView, InputMethodManager.SHOW_IMPLICIT);
            }
        });
    }

    /**
     * Whether the keyboard comes only when the app asks for it, as it is to while
     * a text field has GPUI's focus.
     *
     * <p>NativeActivity.onCreate sets SOFT_INPUT_STATE_UNSPECIFIED and
     * SOFT_INPUT_ADJUST_RESIZE on the window, on every Android this runs on. The
     * second is kept here; the first is what changes. Under it a window
     * that comes forward with a text editor focused, as from the home screen, is
     * given the keyboard by the system, though its user had closed it. With
     * SOFT_INPUT_STATE_HIDDEN it is not, and the app says whether it comes back.
     * Without a field the unspecified state is the right one: it takes away a
     * keyboard that another window left.</p>
     */
    private void appAsksForKeyboard(boolean only) {
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                | (only
                        ? WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN
                        : WindowManager.LayoutParams.SOFT_INPUT_STATE_UNSPECIFIED));
    }

    /**
     * Called by Rust when something other than the input method changed the
     * field: it gets a new connection, and the keyboard stays as it is.
     */
    public void gpuiRestartInput() {
        runOnUiThread(() -> inputView.restartInput());
    }

    /** Called by Rust when a hardware key moved the cursor of an open connection. */
    public void gpuiTellTextCursor() {
        runOnUiThread(() -> inputView.tellTextCursor());
    }

    /** Called by Rust: where the text cursor is, in the window's pixels. */
    public void gpuiSetCursor(float x, float top, float bottom) {
        runOnUiThread(() -> {
            InputMethodManager manager =
                    (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (manager == null || inputView == null) {
                return;
            }
            int[] window = new int[2];
            getWindow().getDecorView().getLocationOnScreen(window);
            Matrix toScreen = new Matrix();
            toScreen.setTranslate(window[0], window[1]);
            // Of the view that has the input connection: the manager takes no other's.
            manager.updateCursorAnchorInfo(inputView, new CursorAnchorInfo.Builder()
                    .setMatrix(toScreen)
                    .setInsertionMarkerLocation(x, top, top + (bottom - top) * 0.8f, bottom,
                            CursorAnchorInfo.FLAG_HAS_VISIBLE_REGION)
                    .build());
        });
    }

    /** Called by Rust; safely hides the software keyboard on the UI thread. */
    public void gpuiHideKeyboard() {
        runOnUiThread(() -> {
            InputMethodManager manager =
                    (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (manager != null) {
                manager.hideSoftInputFromWindow(inputView.getWindowToken(), 0);
            }
            inputView.setEditor(false);
            appAsksForKeyboard(false);
            // Else the input method goes on with the field that was: a view that
            // loses focus with none after it stays the one it serves.
            inputView.restartInput();
        });
    }

    /** Called by Rust after an AccessKit tree update. */
    public void gpuiAccessibilityChanged() {
        if (!accessibilityChangeScheduled.compareAndSet(false, true)) {
            return;
        }
        runOnUiThread(() -> {
            if (inputView == null) {
                accessibilityChangeScheduled.set(false);
                return;
            }
            inputView.postOnAnimation(() -> {
                accessibilityChangeScheduled.set(false);
                inputView.accessibilityProvider.invalidateSnapshot();
                inputView.sendAccessibilityEvent(
                        AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED);
            });
        });
    }

    /** Called by Rust when a key was taken, for the button with the focus to be heard first. */
    public void gpuiCallReaderToFocus() {
        runOnUiThread(() -> {
            if (inputView != null) {
                inputView.accessibilityProvider.callReaderToFocus();
            }
        });
    }

    /**
     * Ask Android to open a local file with the user's system handler.
     *
     * <p>The GPUI platform thread is not guaranteed to be the Android UI
     * thread, so the entire operation is marshalled through
     * {@link #runOnUiThread(Runnable)}. The provider gives the receiving app a
     * read-only, temporary content URI; a {@code file://} URI is rejected by
     * Android 7 and later.</p>
     */
    public void gpuiOpenWithSystem(String path) {
        if (path == null || path.isEmpty()) {
            return;
        }

        runOnUiThread(() -> {
            File file = new File(path);
            if (!file.isFile()) {
                return;
            }

            try {
                Uri uri = GpuiFileProvider.registerFile(this, file);
                String mimeType = getContentResolver().getType(uri);
                if (mimeType == null) {
                    mimeType = "application/octet-stream";
                }

                Intent intent = new Intent(Intent.ACTION_VIEW)
                        .setDataAndType(uri, mimeType)
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(intent);
            } catch (ActivityNotFoundException | IOException | SecurityException e) {
                // No compatible handler is a normal user/device condition.
                // Do not include the local path in logs.
                android.util.Log.w("GpuiActivity", "Unable to open file with a system handler", e);
            }
        });
    }

    // --- Video surfaces (GpuiVideoLayer, video_surface.rs) -------------------

    /**
     * Keeps the window's format one with alpha, whoever changes the window.
     *
     * <p>Asking once in {@code onCreate} is not enough. When a window whose
     * surface the app takes is attached, ViewRootImpl sets the format back to the
     * window's default, which is opaque under an opaque window background. Its
     * own copy of the attributes is older, so nothing shows until the next time
     * anything pushes the window's: any flag, or a resume on Android 9 and 10.
     * Every change the framework makes to a window's attributes comes through
     * here with the attributes themselves, before they are pushed.</p>
     */
    @Override
    public void onWindowAttributesChanged(WindowManager.LayoutParams params) {
        if (!PixelFormat.formatHasAlpha(params.format)) {
            params.format = PixelFormat.TRANSLUCENT;
        }
        super.onWindowAttributesChanged(params);
    }

    /** The reset above also makes the window forget that a format was asked for: ask again. */
    @Override
    public void onAttachedToWindow() {
        super.onAttachedToWindow();
        getWindow().setFormat(PixelFormat.TRANSLUCENT);
    }

    /** Holds the video surface behind the window. UI thread only; made on first use. */
    private GpuiVideoLayer videoLayer;

    /**
     * Called by Rust: show video view {@code view} at this box of the window's
     * surface, in physical pixels, making the view if it is new (it then
     * replaces the one before it).
     */
    public void gpuiVideoPlace(long view, int left, int top, int width, int height) {
        runOnUiThread(() -> {
            if (isDestroyed()) {
                return;
            }
            if (videoLayer == null) {
                videoLayer = new GpuiVideoLayer(this);
                // The decor view: its origin is the window surface's, which
                // GPUI draws from. First, so it is behind every other view.
                ((ViewGroup) getWindow().getDecorView()).addView(
                        videoLayer, 0, new ViewGroup.LayoutParams(
                                ViewGroup.LayoutParams.MATCH_PARENT,
                                ViewGroup.LayoutParams.MATCH_PARENT));
            }
            videoLayer.place(view, left, top, width, height);
        });
    }

    /** Called by Rust: hide {@code view}; its surface is destroyed until it is placed again. */
    public void gpuiVideoHide(long view) {
        runOnUiThread(() -> {
            if (videoLayer != null) {
                videoLayer.hide(view);
            }
        });
    }

    /** Called by Rust: remove {@code view} and its surface for good. */
    public void gpuiVideoRemove(long view) {
        runOnUiThread(() -> {
            if (videoLayer != null) {
                videoLayer.remove(view);
            }
        });
    }

    // --- The window's edges (insets.rs) --------------------------------------

    private static native void nativeWindowInsets(int[] report, boolean byType);

    /** The bars' icons are dark, over a light screen. */
    private boolean darkBarIcons;
    private boolean barsHidden;

    /**
     * Gives GPUI the whole window, under the system's bars and beside a display
     * cutout, on every Android: what targets Android 15 is drawn so anyway. What
     * covers the edges is reported instead, and the app keeps clear of it.
     */
    private void drawEdgeToEdge() {
        Window window = getWindow();
        window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
        window.setStatusBarColor(Color.TRANSPARENT);
        window.setNavigationBarColor(Color.TRANSPARENT);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.setStatusBarContrastEnforced(false);
            window.setNavigationBarContrastEnforced(false);
        }
        WindowManager.LayoutParams attributes = window.getAttributes();
        attributes.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        window.setAttributes(attributes);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false);
        }
        View decor = window.getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            // A view has one such listener, so the keyboard is reported from it too.
            reportInsets(insets);
            nativeKeyboardShown(showsKeyboard(insets));
            return view.onApplyWindowInsets(insets);
        });
        decor.addOnLayoutChangeListener((view, left, top, right, bottom,
                oldLeft, oldTop, oldRight, oldBottom) -> keepEdgeGestures());
        applySystemBars();
    }

    /** What {@code WindowInsets::from_report} reads, in the window's pixels. */
    @SuppressWarnings("deprecation")
    private static void reportInsets(WindowInsets insets) {
        int[] report = new int[11];
        boolean byType = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R;
        if (byType) {
            android.graphics.Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
            report[0] = bars.left;
            report[1] = bars.top;
            report[2] = bars.right;
            report[3] = bars.bottom;
            report[8] = insets.getInsets(
                    WindowInsets.Type.mandatorySystemGestures()).bottom;
            report[9] = insets.getInsets(WindowInsets.Type.ime()).bottom;
        } else {
            report[0] = insets.getSystemWindowInsetLeft();
            report[1] = insets.getSystemWindowInsetTop();
            report[2] = insets.getSystemWindowInsetRight();
            report[3] = insets.getSystemWindowInsetBottom();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                report[8] = insets.getMandatorySystemGestureInsets().bottom;
            }
            report[10] = insets.getStableInsetBottom();
        }
        android.view.DisplayCutout cutout = insets.getDisplayCutout();
        if (cutout != null) {
            report[4] = cutout.getSafeInsetLeft();
            report[5] = cutout.getSafeInsetTop();
            report[6] = cutout.getSafeInsetRight();
            report[7] = cutout.getSafeInsetBottom();
        }
        nativeWindowInsets(report, byType);
    }

    /**
     * Called by Rust: the bars' icons dark, for a light screen, or light; and the
     * bars hidden, for a screen that is all the app's, until a swipe from an edge
     * shows them for a moment.
     */
    public void gpuiSetSystemBars(boolean darkIcons, boolean hidden) {
        runOnUiThread(() -> {
            darkBarIcons = darkIcons;
            barsHidden = hidden;
            applySystemBars();
        });
    }

    @SuppressWarnings("deprecation")
    private void applySystemBars() {
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            WindowInsetsController bars = getWindow().getInsetsController();
            if (bars != null) {
                int dark = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                bars.setSystemBarsAppearance(darkBarIcons ? dark : 0, dark);
                bars.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                if (barsHidden) {
                    bars.hide(WindowInsets.Type.systemBars());
                } else {
                    bars.show(WindowInsets.Type.systemBars());
                }
            }
        } else {
            // Without LAYOUT_STABLE, which would go on reporting hidden bars.
            int flags = View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
            if (darkBarIcons) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                        | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            }
            if (barsHidden) {
                flags |= View.SYSTEM_UI_FLAG_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                        | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY;
            }
            decor.setSystemUiVisibility(flags);
        }
        keepEdgeGestures();
    }

    /**
     * While the bars are hidden a swipe that begins at the window's edge is the
     * app's; the bars it shows can then be used as ever.
     */
    private void keepEdgeGestures() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return;
        }
        View decor = getWindow().getDecorView();
        decor.setSystemGestureExclusionRects(barsHidden
                ? Collections.singletonList(new Rect(0, 0, decor.getWidth(), decor.getHeight()))
                : Collections.<Rect>emptyList());
    }

    // --- Until the first frame -----------------------------------------------

    /** Longest the launch screen stays for a frame that does not come. */
    private static final long FIRST_FRAME_WAIT_MS = 2000;

    private static native void nativeSurfaceNumber(int number);

    /** The present surface's: a frame may be heard of after its surface went. */
    private int surfaceNumber;
    /** The window's surface has a frame of GPUI's on it. */
    private boolean frameShown;
    /** The activity is on screen. Off it GPUI draws nothing, and there is nothing to wait for. */
    private boolean started;
    /** Tells the system that the window is drawn. */
    private Runnable windowDrawn;
    private final Runnable stopWaiting = this::reportWindowDrawn;

    @Override
    protected void onStart() {
        started = true;
        super.onStart();
    }

    @Override
    protected void onStop() {
        started = false;
        reportWindowDrawn();
        super.onStop();
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        frameShown = false;
        nativeSurfaceNumber(++surfaceNumber);
        super.surfaceCreated(holder);
    }

    /**
     * NativeActivity answers at once that the window is drawn, and the system takes
     * the launch screen away from a surface with nothing on it. For a new surface the
     * answer waits for GPUI's first frame.
     */
    @Override
    public void surfaceRedrawNeededAsync(SurfaceHolder holder, Runnable drawingFinished) {
        surfaceRedrawNeeded(holder);
        reportWindowDrawn();
        if (frameShown || !started) {
            drawingFinished.run();
            return;
        }
        windowDrawn = drawingFinished;
        getWindow().getDecorView().postDelayed(stopWaiting, FIRST_FRAME_WAIT_MS);
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        reportWindowDrawn();
        super.surfaceDestroyed(holder);
    }

    /** Called by Rust, for each surface once: a frame was drawn on surface {@code number}. */
    public void gpuiFirstFrame(int number) {
        runOnUiThread(() -> {
            if (number != surfaceNumber) {
                return;
            }
            frameShown = true;
            reportWindowDrawn();
        });
    }

    private void reportWindowDrawn() {
        getWindow().getDecorView().removeCallbacks(stopWaiting);
        Runnable drawn = windowDrawn;
        windowDrawn = null;
        if (drawn != null) {
            drawn.run();
        }
    }

    // --- The person's settings (jni::system_settings) ------------------------

    private static native void nativeSystemSettings(
            float fontScale, float animatorScale, boolean highContrastText);

    /** {@code Settings.Secure.ACCESSIBILITY_HIGH_TEXT_CONTRAST_ENABLED}, which is not public. */
    private static final String HIGH_CONTRAST_TEXT = "high_text_contrast_enabled";

    private final ContentObserver systemSettings =
            new ContentObserver(new Handler(Looper.getMainLooper())) {
                @Override
                public void onChange(boolean selfChange) {
                    reportSystemSettings();
                }
            };

    /** The font scale comes with the configuration instead. */
    private void followSystemSettings() {
        followSetting(Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE));
        followSetting(Settings.Secure.getUriFor(HIGH_CONTRAST_TEXT));
    }

    private void followSetting(Uri setting) {
        try {
            getContentResolver().registerContentObserver(setting, false, systemSettings);
        } catch (SecurityException error) {
            // It is still read at start-up and with every other change.
            android.util.Log.w("GpuiActivity", "a setting cannot be followed", error);
        }
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        reportSystemSettings();
    }

    private void reportSystemSettings() {
        boolean highContrastText;
        try {
            highContrastText =
                    Settings.Secure.getInt(getContentResolver(), HIGH_CONTRAST_TEXT, 0) != 0;
        } catch (SecurityException error) {
            // The system may close a setting that is not public to apps.
            highContrastText = false;
        }
        nativeSystemSettings(
                getResources().getConfiguration().fontScale,
                // "Remove animations" sets it to 0, as the developer options can.
                Settings.Global.getFloat(
                        getContentResolver(), Settings.Global.ANIMATOR_DURATION_SCALE, 1f),
                highContrastText);
    }

    /** Encrypt and persist a credential using a non-exportable AES-GCM key. */
    public void gpuiWriteCredential(String alias, byte[] secret) throws Exception {
        SecretKey key = getOrCreateKey(alias);
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key);
        String encoded = Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP)
                + ":"
                + Base64.encodeToString(cipher.doFinal(secret), Base64.NO_WRAP);
        getSharedPreferences(CREDENTIAL_PREFS, MODE_PRIVATE)
                .edit()
                .putString(alias, encoded)
                .apply();
    }

    /** Decrypt a credential, or return null when no value exists. */
    public byte[] gpuiReadCredential(String alias) throws Exception {
        String encoded = getSharedPreferences(CREDENTIAL_PREFS, MODE_PRIVATE)
                .getString(alias, null);
        if (encoded == null) {
            return null;
        }
        String[] parts = encoded.split(":", 2);
        if (parts.length != 2) {
            throw new IllegalStateException("Malformed GPUI credential");
        }
        KeyStore store = KeyStore.getInstance(KEYSTORE);
        store.load(null);
        SecretKey key = (SecretKey) store.getKey(alias, null);
        if (key == null) {
            return null;
        }
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(
                Cipher.DECRYPT_MODE,
                key,
                new GCMParameterSpec(128, Base64.decode(parts[0], Base64.NO_WRAP)));
        return cipher.doFinal(Base64.decode(parts[1], Base64.NO_WRAP));
    }

    /** Delete both the encrypted payload and its AndroidKeyStore key. */
    public void gpuiDeleteCredential(String alias) throws Exception {
        getSharedPreferences(CREDENTIAL_PREFS, MODE_PRIVATE).edit().remove(alias).apply();
        KeyStore store = KeyStore.getInstance(KEYSTORE);
        store.load(null);
        if (store.containsAlias(alias)) {
            store.deleteEntry(alias);
        }
    }

    private SecretKey getOrCreateKey(String alias) throws Exception {
        KeyStore store = KeyStore.getInstance(KEYSTORE);
        store.load(null);
        SecretKey existing = (SecretKey) store.getKey(alias, null);
        if (existing != null) {
            return existing;
        }
        KeyGenerator generator =
                KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE);
        generator.init(new KeyGenParameterSpec.Builder(
                        alias,
                        KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setRandomizedEncryptionRequired(true)
                .build());
        return generator.generateKey();
    }

    private static final class GpuiInputView extends View {
        private final GpuiAccessibilityProvider accessibilityProvider;

        GpuiInputView(Context context) {
            super(context);
            accessibilityProvider = new GpuiAccessibilityProvider(this);
            setEditor(false);
        }

        /**
         * Whether this view can have the focus, which it is to have only while a
         * text field has GPUI's. Android gives it to a view that can when the
         * window opens and at the first hardware key, shows the keyboard of a
         * text editor that has it when the window opens, and takes an arrow, Tab
         * or Enter that brought it for spent.
         */
        void setEditor(boolean editor) {
            if (editor) {
                setFocusableInTouchMode(true);
            } else {
                setFocusable(false);
            }
        }

        /** Gives the input method a new connection. Returns its manager, if any. */
        InputMethodManager restartInput() {
            InputMethodManager manager = (InputMethodManager)
                    getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (manager != null) {
                manager.restartInput(this);
            }
            return manager;
        }

        /** As Android's own fields after a key: the input method then asks for the text. */
        void tellTextCursor() {
            InputMethodManager manager = (InputMethodManager)
                    getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            int[] selection = new int[2];
            if (manager != null && nativeTextCursor(selection)) {
                // -1: no word is being composed.
                manager.updateSelection(this, selection[0], selection[1], -1, -1);
            }
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return nativeHasTextField();
        }

        @Override
        public AccessibilityNodeProvider getAccessibilityNodeProvider() {
            return accessibilityProvider;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo attributes) {
            int[] options = new int[2];
            long connection = nativeOpenConnection(options);
            if (connection == 0) {
                // No text field has focus.
                attributes.inputType = EditorInfo.TYPE_NULL;
                return null;
            }
            attributes.inputType = options[0];
            attributes.imeOptions = options[1];
            // Of a password and of a field not drawn yet: no text, and 0.
            int[] selection = new int[2];
            String text = nativeInitialText(connection, selection);
            attributes.initialSelStart = selection[0];
            attributes.initialSelEnd = selection[1];
            // It goes by the type and the selection set above. An Android before 11 has
            // no such thing: there the input method asks its connection for the text.
            if (text != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                attributes.setInitialSurroundingText(text);
            }
            return new GpuiInputConnection(this, connection);
        }
    }

    /**
     * Passes every call on, with the number of the connection. Whether it is
     * still the open one, what an edit does and what a query is told are decided
     * in text_input.rs. No text is kept here: there is no {@link Editable}, so
     * what {@link BaseInputConnection} would answer from one has to be here too.
     */
    private static final class GpuiInputConnection extends BaseInputConnection {
        /** What nativeSendKey answers (jni.rs); 0 is a connection that has ended. */
        private static final int KEY_TAKEN = 1;
        private static final int KEY_FOR_ANDROID = 2;

        private final long connection;

        GpuiInputConnection(View view, long connection) {
            super(view, true);
            this.connection = connection;
        }

        @Override
        public Editable getEditable() {
            return null;
        }

        private static String string(CharSequence text) {
            return text == null ? "" : text.toString();
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            return nativeCommitText(connection, string(text), newCursorPosition);
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            return nativeSetComposingText(connection, string(text), newCursorPosition);
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            return nativeSetComposingRegion(connection, start, end);
        }

        @Override
        public boolean finishComposingText() {
            return nativeFinishComposingText(connection);
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            return nativeDeleteSurroundingText(connection, beforeLength, afterLength, false);
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            return nativeDeleteSurroundingText(connection, beforeLength, afterLength, true);
        }

        /** From Android 14, how a picked suggestion replaces a committed word. */
        @Override
        public boolean replaceText(int start, int end, CharSequence text,
                int newCursorPosition, TextAttribute textAttribute) {
            return nativeReplaceText(connection, start, end, string(text), newCursorPosition);
        }

        @Override
        public boolean setSelection(int start, int end) {
            return nativeSetSelection(connection, start, end);
        }

        /** Keys go the way of the edits, in their order and from an open connection only. */
        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event == null) {
                return false;
            }
            int action = event.getAction();
            if (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP) {
                return false;
            }
            int answer = nativeSendKey(connection, event.getDeviceId(), event.getKeyCode(),
                    action == KeyEvent.ACTION_DOWN, event.getRepeatCount() > 0,
                    event.getMetaState(), event.getUnicodeChar(), event.getUnicodeChar(0));
            // Volume and the like, which some keyboards have: into the window's own key
            // dispatch, as from hardware. The native queue leaves them to Android there.
            return answer == KEY_FOR_ANDROID ? super.sendKeyEvent(event) : answer == KEY_TAKEN;
        }

        @Override
        public CharSequence getTextBeforeCursor(int length, int flags) {
            return nativeTextBeforeCursor(connection, length);
        }

        @Override
        public CharSequence getTextAfterCursor(int length, int flags) {
            return nativeTextAfterCursor(connection, length);
        }

        @Override
        public CharSequence getSelectedText(int flags) {
            String selected = nativeSelectedText(connection);
            return selected == null || selected.isEmpty() ? null : selected;
        }

        @Override
        public SurroundingText getSurroundingText(int beforeLength, int afterLength, int flags) {
            int[] ranges = new int[3];
            String text = nativeSurroundingText(connection, beforeLength, afterLength, ranges);
            return text == null
                    ? null
                    : new SurroundingText(text, ranges[0], ranges[1], ranges[2]);
        }

        @Override
        public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
            int[] ranges = new int[3];
            String text = nativeSurroundingText(
                    connection, Integer.MAX_VALUE, Integer.MAX_VALUE, ranges);
            if (text == null) {
                return null;
            }
            ExtractedText extracted = new ExtractedText();
            extracted.text = text;
            extracted.partialStartOffset = -1;
            extracted.partialEndOffset = -1;
            extracted.startOffset = ranges[2];
            extracted.selectionStart = ranges[0];
            extracted.selectionEnd = ranges[1];
            return extracted;
        }

        @Override
        public int getCursorCapsMode(int reqModes) {
            String before = nativeTextBeforeCursor(connection, CAPS_CONTEXT);
            return before == null
                    ? 0
                    : TextUtils.getCapsMode(before, before.length(), reqModes);
        }

        /** Enough text before the cursor to tell a sentence's start. */
        private static final int CAPS_CONTEXT = 64;
    }

    private static final class GpuiAccessibilityProvider extends AccessibilityNodeProvider {
        private static final int HOST_ID = View.NO_ID;
        private static final int ACTION_CLICK = 1;
        private static final int ACTION_FOCUS = 2;
        private static final int ACTION_INCREMENT = 3;
        private static final int ACTION_DECREMENT = 4;
        /** Of the cursor of a service that reads the screen (reader_cursor.rs). */
        private static final int READER_CAME = 5;
        private static final int READER_LEFT = 6;
        private static final int READER_OFF = 7;
        private static final int READER_ON = 8;
        // One of each for all activities, so that none is kept alive by them.
        // The first goes off with TalkBack while another service stays on.
        private static final AccessibilityManager.TouchExplorationStateChangeListener
                EXPLORING = GpuiAccessibilityProvider::exploringSwitched;
        private static final AccessibilityManager.AccessibilityStateChangeListener
                ENABLED = on -> {
                    if (!on) {
                        nativeAccessibilityAction(0, READER_OFF);
                    }
                };

        private final View host;
        private final AccessibilityManager manager;
        private final Map<Long, Integer> virtualIds = new HashMap<>();
        private final Map<Integer, Long> nodeIds = new HashMap<>();
        private final Map<Long, JSONObject> nodesById = new HashMap<>();
        private final Map<Long, Long> parentIds = new HashMap<>();
        private JSONObject cachedSnapshot;
        private int nextVirtualId = 1;
        private int accessibilityFocusedId = HOST_ID;
        private boolean cursorComes;

        GpuiAccessibilityProvider(View host) {
            this.host = host;
            manager = (AccessibilityManager)
                    host.getContext().getSystemService(Context.ACCESSIBILITY_SERVICE);
            manager.addTouchExplorationStateChangeListener(EXPLORING);
            manager.addAccessibilityStateChangeListener(ENABLED);
            if (manager.isTouchExplorationEnabled()) {
                exploringSwitched(true);
            }
        }

        /**
         * Whether a service that speaks or writes braille is on. TalkBack can be
         * without touch exploration, and a service that speaks need not have a cursor.
         */
        private boolean readerIsOn() {
            return manager.isTouchExplorationEnabled()
                    || !manager.getEnabledAccessibilityServiceList(
                                    AccessibilityServiceInfo.FEEDBACK_SPOKEN
                                            | AccessibilityServiceInfo.FEEDBACK_BRAILLE)
                            .isEmpty();
        }

        private static void exploringSwitched(boolean on) {
            nativeAccessibilityAction(0, on ? READER_ON : READER_OFF);
        }

        private JSONObject snapshot() throws JSONException {
            if (cachedSnapshot != null) {
                return cachedSnapshot;
            }
            String json = nativeAccessibilitySnapshot();
            JSONObject snapshot = new JSONObject(json == null || json.isEmpty() ? "{}" : json);
            rebuildNodeIndex(snapshot);
            cachedSnapshot = snapshot;
            return snapshot;
        }

        void invalidateSnapshot() {
            cachedSnapshot = null;
            nodesById.clear();
            parentIds.clear();
        }

        private void rebuildNodeIndex(JSONObject snapshot) throws JSONException {
            nodesById.clear();
            parentIds.clear();
            JSONArray nodes = snapshot.optJSONArray("nodes");
            if (nodes != null) {
                for (int index = 0; index < nodes.length(); index++) {
                    JSONObject node = nodes.getJSONObject(index);
                    if (node.has("id")) {
                        nodesById.put(
                                GpuiAccessibilityNodeId.fromJsonValue(node.get("id")), node);
                    }
                }
                for (Map.Entry<Long, JSONObject> entry : nodesById.entrySet()) {
                    JSONArray children = entry.getValue().optJSONArray("children");
                    if (children == null) {
                        continue;
                    }
                    for (int index = 0; index < children.length(); index++) {
                        parentIds.put(
                                GpuiAccessibilityNodeId.fromJsonValue(children.get(index)),
                                entry.getKey());
                    }
                }
            }

            Iterator<Map.Entry<Long, Integer>> ids = virtualIds.entrySet().iterator();
            while (ids.hasNext()) {
                Map.Entry<Long, Integer> entry = ids.next();
                if (!nodesById.containsKey(entry.getKey())) {
                    nodeIds.remove(entry.getValue());
                    ids.remove();
                }
            }
        }

        private int virtualId(long nodeId) {
            Integer existing = virtualIds.get(nodeId);
            if (existing != null) {
                return existing;
            }
            if (nextVirtualId <= 0) {
                throw new IllegalStateException("Android accessibility virtual IDs are exhausted");
            }
            // AccessKit IDs are unsigned 64-bit values; Android's virtual
            // view IDs are positive 32-bit integers, so keep an explicit map.
            int id = nextVirtualId++;
            virtualIds.put(nodeId, id);
            nodeIds.put(id, nodeId);
            return id;
        }

        private JSONObject findNode(long nodeId) {
            return nodesById.get(nodeId);
        }

        private Long findParent(long nodeId) {
            return parentIds.get(nodeId);
        }

        @Override
        public AccessibilityNodeInfo createAccessibilityNodeInfo(int virtualViewId) {
            try {
                JSONObject snapshot = snapshot();
                if (virtualViewId == HOST_ID) {
                    AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain(host);
                    host.onInitializeAccessibilityNodeInfo(info);
                    info.setPackageName(host.getContext().getPackageName());
                    info.setClassName(GpuiActivity.class.getName());
                    info.setSource(host);
                    info.setVisibleToUser(true);
                    if (!snapshot.isNull("root")) {
                        JSONObject root = findNode(
                                GpuiAccessibilityNodeId.fromJsonValue(snapshot.get("root")));
                        JSONArray children = root == null ? null : root.optJSONArray("children");
                        if (children != null) {
                            for (int index = 0; index < children.length(); index++) {
                                info.addChild(host, virtualId(
                                        GpuiAccessibilityNodeId.fromJsonValue(children.get(index))));
                            }
                        }
                    }
                    return info;
                }

                Long nodeId = nodeIds.get(virtualViewId);
                if (nodeId == null) {
                    return null;
                }
                JSONObject node = findNode(nodeId);
                if (node == null) {
                    return null;
                }

                AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain();
                info.setPackageName(host.getContext().getPackageName());
                info.setSource(host, virtualViewId);
                Long parent = findParent(nodeId);
                Long rootId = snapshot.isNull("root")
                        ? null
                        : GpuiAccessibilityNodeId.fromJsonValue(snapshot.get("root"));
                if (parent == null || (rootId != null && parent.equals(rootId))) {
                    info.setParent(host);
                } else {
                    info.setParent(host, virtualId(parent));
                }

                String role = node.optString("role", "Unknown");
                boolean editable = node.optBoolean("editable", false);
                info.setClassName(editable
                        ? android.widget.EditText.class.getName()
                        : classNameForRole(role));
                String label = node.isNull("label") ? "" : node.optString("label", "");
                String value = node.isNull("value") ? "" : node.optString("value", "");
                String description = node.isNull("description")
                        ? ""
                        : node.optString("description", "");
                info.setContentDescription(label.isEmpty() ? description : label);
                if (!value.isEmpty()) {
                    info.setText(value);
                }
                info.setPassword(node.optBoolean("password", false));
                info.setEditable(editable);
                info.setEnabled(!node.optBoolean("disabled", false));
                info.setVisibleToUser(true);

                JSONArray bounds = node.optJSONArray("bounds");
                if (bounds != null && bounds.length() == 4) {
                    // The Android renderer sends physical pixels, as
                    // getLocationOnScreen does.
                    Rect parentBounds = new Rect(
                            (int) Math.floor(bounds.getDouble(0)),
                            (int) Math.floor(bounds.getDouble(1)),
                            (int) Math.ceil(bounds.getDouble(2)),
                            (int) Math.ceil(bounds.getDouble(3)));
                    info.setBoundsInParent(parentBounds);
                    int[] location = new int[2];
                    // GPUI draws into the window's surface, from the window's
                    // corner, wherever `host` is in it.
                    host.getRootView().getLocationOnScreen(location);
                    parentBounds.offset(location[0], location[1]);
                    info.setBoundsInScreen(parentBounds);
                }

                JSONArray children = node.optJSONArray("children");
                if (children != null) {
                    for (int index = 0; index < children.length(); index++) {
                        info.addChild(host, virtualId(
                                GpuiAccessibilityNodeId.fromJsonValue(children.get(index))));
                    }
                }

                boolean clickable = node.optBoolean("click", false);
                boolean focusable = node.optBoolean("focus", false) || clickable;
                info.setClickable(clickable);
                info.setFocusable(focusable);
                if (clickable) {
                    info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_CLICK);
                }
                if (focusable) {
                    info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_FOCUS);
                }
                info.addAction(
                        virtualViewId == accessibilityFocusedId
                                ? AccessibilityNodeInfo.AccessibilityAction.ACTION_CLEAR_ACCESSIBILITY_FOCUS
                                : AccessibilityNodeInfo.AccessibilityAction.ACTION_ACCESSIBILITY_FOCUS);
                if (node.optBoolean("increment", false)) {
                    info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_FORWARD);
                }
                if (node.optBoolean("decrement", false)) {
                    info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_BACKWARD);
                }
                info.setAccessibilityFocused(virtualViewId == accessibilityFocusedId);
                return info;
            } catch (JSONException error) {
                return null;
            }
        }

        @Override
        public boolean performAction(int virtualViewId, int action, Bundle arguments) {
            if (action == AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS) {
                // It comes for an element that is gone as well, and from
                // within the event below for the one before it.
                if (accessibilityFocusedId == virtualViewId && !cursorComes) {
                    accessibilityFocusedId = HOST_ID;
                    nativeAccessibilityAction(0, readerIsOn() ? READER_LEFT : READER_OFF);
                }
                if (manager.isEnabled()) {
                    sendVirtualEvent(
                            virtualViewId,
                            AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED);
                }
                return true;
            }
            Long nodeId = nodeIds.get(virtualViewId);
            if (nodeId == null) {
                return false;
            }
            if (action == AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS) {
                accessibilityFocusedId = virtualViewId;
                cursorComes = true;
                try {
                    sendVirtualEvent(
                            virtualViewId,
                            AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED);
                } finally {
                    cursorComes = false;
                }
                return nativeAccessibilityAction(nodeId, READER_CAME);
            }
            if (action == AccessibilityNodeInfo.ACTION_CLICK) {
                return nativeAccessibilityAction(nodeId, ACTION_CLICK);
            }
            if (action == AccessibilityNodeInfo.ACTION_FOCUS) {
                return nativeAccessibilityAction(nodeId, ACTION_FOCUS);
            }
            if (action == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD) {
                return nativeAccessibilityAction(nodeId, ACTION_INCREMENT);
            }
            if (action == AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD) {
                return nativeAccessibilityAction(nodeId, ACTION_DECREMENT);
            }
            return false;
        }

        /** The cursor comes to what has the focus, for the service to read it out. */
        void callReaderToFocus() {
            if (!manager.isEnabled() || !readerIsOn()) {
                // It was turned off without a word: no other press is taken.
                nativeAccessibilityAction(0, READER_OFF);
                return;
            }
            invalidateSnapshot();
            try {
                JSONObject snapshot = snapshot();
                if (snapshot.isNull("focus")
                        || snapshot.get("focus").equals(snapshot.opt("root"))) {
                    return;
                }
                long focus = GpuiAccessibilityNodeId.fromJsonValue(snapshot.get("focus"));
                if (findNode(focus) != null) {
                    performAction(
                            virtualId(focus),
                            AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS,
                            null);
                }
            } catch (JSONException error) {
                // Nothing to come to; the next press counts all the same.
            }
        }

        private void sendVirtualEvent(int virtualViewId, int eventType) {
            AccessibilityEvent event = AccessibilityEvent.obtain(eventType);
            event.setPackageName(host.getContext().getPackageName());
            event.setClassName(GpuiActivity.class.getName());
            event.setSource(host, virtualViewId);
            if (host.getParent() != null) {
                host.getParent().requestSendAccessibilityEvent(host, event);
            }
        }

        private static String classNameForRole(String role) {
            if (role.contains("Button")) {
                return android.widget.Button.class.getName();
            }
            if (role.contains("CheckBox")) {
                return android.widget.CheckBox.class.getName();
            }
            if (role.contains("Switch")) {
                return android.widget.Switch.class.getName();
            }
            if (role.contains("Slider")) {
                return android.widget.SeekBar.class.getName();
            }
            if (role.contains("Image")) {
                return android.widget.ImageView.class.getName();
            }
            return android.widget.TextView.class.getName();
        }
    }
}
