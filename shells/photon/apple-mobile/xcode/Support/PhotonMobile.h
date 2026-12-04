// The C ABI of `libphoton_mobile.a` (shells/photon/apple-mobile/src/lib.rs). Bridging header for
// the Swift host. Every call is main-thread only; a `PhotonDone` may be called on any thread.
#ifndef PhotonMobile_h
#define PhotonMobile_h

#include <stdbool.h>
#include <stdint.h>

// The host's video view, as callbacks the app model calls.
typedef struct {
    void *context;
    void (*set_video_visible)(void *context, bool visible);
    // A rectangle in GPUI points; the host scales by its zoom.
    void (*place_video)(void *context, float x, float y, float width, float height);
    // Install a fresh CAMetalLayer; return the old one retained (+1).
    void *(*replace_video_layer)(void *context);
    // The current CAMetalLayer, unretained.
    void *(*video_layer)(void *context);
    // Scale the picture into the room the HUD leaves: the video view's rectangle (as placed) and
    // the fitted box, in GPUI points (the host scales by its zoom). A presentation transform on
    // the layer only: the view, the layer's bounds and the drawable keep their size.
    void (*fit_video)(void *context, float x, float y, float width, float height, float fitted_x,
                      float fitted_y, float fitted_width, float fitted_height);
} PhotonHost;

// The host's system switches, as callbacks the app model calls (main thread). Valid for as long
// as the process runs.
typedef struct {
    void *context;
    // UIApplication.isIdleTimerDisabled: on while a stream plays (the holds are counted in Rust).
    void (*set_idle_timer_disabled)(void *context, bool disabled);
} PhotonSystem;

// What the host read about the device, for the capability report.
typedef struct {
    const char *os_name;
    const char *os_version;
    uint32_t width_px;
    uint32_t height_px;
    double scale;
    double refresh_hz;
    // UIDevice.userInterfaceIdiom: 0 phone, 1 pad, 2 TV.
    uint32_t idiom;
} PhotonDevice;

// Create GPUI's view inside `parent` (a UIView) with the app model. `seed` is NULL, or (debug
// builds) a fixture seed's name. Returns the context for the other calls, or NULL. Push the
// accessibility settings (photon_mobile_set_accessibility) first.
void *photon_mobile_create(void *parent, float width, float height, float scale, bool tvos,
                           float safe_top, float safe_left, float safe_bottom, float safe_right,
                           PhotonHost host, PhotonSystem system, PhotonDevice device,
                           const char *seed);
// UIAccessibility's Reduce Motion, Darker System Colors (Increase Contrast) and Reduce
// Transparency, and (iOS) the body text style's size against its default 17 pt (1.0 on tvOS).
// Before photon_mobile_create, and again on every change.
void photon_mobile_set_accessibility(bool reduce_motion, bool increase_contrast,
                                     bool reduce_transparency, float text_scale);
void photon_mobile_request_frame(void *context);
void photon_mobile_resize(void *context, float width, float height, float scale);
void photon_mobile_set_safe_area(float top, float left, float bottom, float right);
// The display's refresh rate in Hz (UIScreen.maximumFramesPerSecond), once the view exists and on
// every change. Core reports it with its telemetry.
void photon_mobile_set_refresh_rate(double hz);
// The host's end of a background task: `done(context)` is called exactly once, from any thread.
typedef struct {
    void *context;
    void (*done)(void *context);
} PhotonDone;

// The scene entered the background: the app model detaches from a session playing and leaves it
// running on the host for a return within the grace (120 s), stops anything else that could be on
// the host (a launch still in flight too) and waits (bounded, off the main thread) until the host
// holds no session it stopped, or the budget ends, and for storage changes still queued. Returns
// at once; `done` is called when the wait is over. The host decides nothing; it holds a background
// task until `done`.
void photon_mobile_entered_background(PhotonDone done);
// The scene is entering the foreground: frames are drawn again (none are drawn in the background),
// and background work from photon_mobile_entered_background that has not run yet is skipped.
// Game input and a session left running on the host resume on photon_mobile_set_active(true)
// (within the grace; after it, the could-not-rejoin card shows).
// A new scene needs no such call: photon_mobile_create starts with frames on.
void photon_mobile_entering_foreground(void);
// The scene became active (sceneDidBecomeActive, true) or is resigning active
// (sceneWillResignActive: Control Center, the notification shade, the app switcher, the way into
// the background). Game input flows only while active; resigning releases every held input.
void photon_mobile_set_active(bool active);
// The system's media services were reset (AVAudioSession.mediaServicesWereResetNotification),
// called after the host has set its audio session up again: a live stream rebuilds its audio
// output on it. Callable before the view exists. Main thread only.
void photon_mobile_audio_services_reset(void);
// The app is terminating or its scene is discarded: end the session, drain the storage queue
// (bounded: at most 3 s). Once; call before photon_mobile_destroy.
void photon_mobile_terminate(void);
void photon_mobile_destroy(void *context);

// The keyboard the focused text field asks for, as of the last frame: 0 none focused, 1 URL,
// 2 e-mail, 3 secure (any password field), 4 default (any other field).
int32_t photon_mobile_focused_field(void);
// tvOS: the remote's Select (or a controller's A through UIKit): the on-screen keyboard on a
// focused text field, else `enter` for the focused control.
void photon_mobile_select(void);
// tvOS, as of the last frame: Menu (Back) has nothing left to do in the app, so the host hands the
// press to the system (which leaves the app for the Home screen).
bool photon_mobile_back_leaves_app(void);
// tvOS, as of the last frame: controller events pass through UIKit
// (GCEventViewController.controllerUserInteractionEnabled); false while a game is played with a
// controller connected (no loader, failure card or summoned HUD over the picture).
bool photon_mobile_controllers_to_system(void);
// A game controller connected or disconnected (GCControllerDidConnect / DidDisconnect): the view
// counts them again and draws, so tvOS's controllers_to_system and iOS's on-screen pad (Auto)
// follow at once.
void photon_mobile_controllers_changed(void);
// As of the last frame: a session is on screen. iOS: the host defers the system's edge gestures
// and lets the home indicator hide while it is.
bool photon_mobile_session_on_screen(void);
// iOS: the screen's fold in GPUI points (UIView.reservedRegions(kind: .division), iOS 27.1).
// `kind` 0: flat, closed or no fold. 1: folded across, the band start..end from the top (the
// session puts the stream above the fold and the controls below). 2: folded top to bottom, the
// band start..end from the leading edge (nothing interactive is laid on it).
void photon_mobile_set_posture(int32_t kind, float start, float end);
// Debug builds only (not exported by a release library; call under #if DEBUG).
// iOS: the split setting (stream on top, controls below on an upright phone), as the HUD's
// Split toggle sets it: the --split launch option.
void photon_mobile_set_touch_split(bool on);
// Debug builds only. Debug launch option: the on-screen pad's setting, "auto", "on" or "off"
// (not kept).
void photon_mobile_set_touch_controls(const char *choice);
// Debug builds with core's fake engine (`build.sh --fake-engine`): it presents nothing, so the
// video layer carries a test card instead.
bool photon_mobile_fake_engine(void);
// Dispatch a keystroke as gpui-ios does for a remote press (`enter`, `down`, `escape`, ...).
void photon_mobile_send_key(const char *key);
// Debug builds: delete this app's `.dev` Keychain items.
void photon_mobile_forget_dev_keychain(void);

#endif
