package dev.accreleus.photon;

import android.content.Context;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;

/**
 * The calls for Android's audio focus. When it is asked for and what an answer means is the Rust
 * side's ({@code shells/photon/src/platform/android_audio_focus.rs}), which calls this through
 * {@code shells/photon/android/src/sound.rs}.
 *
 * <p>Every request is an object of its own, and its listener knows its number, so a message that comes
 * late is told from one for the request in force.
 */
public final class SoundFocus {
    /** The request in force. */
    private static AudioFocusRequest current;

    private SoundFocus() {}

    /**
     * Make request {@code number}: one of {@code AUDIOFOCUS_REQUEST_*}. It takes the place of the one
     * before, which is given back only now; if it failed, the one before stays in force.
     *
     * <p>{@code USAGE_GAME} has the volume of the "Media" stream, which the engine's sink plays on. No
     * content type: only speech would matter, which the system does not lower by itself.
     */
    public static synchronized int request(Context context, int number) {
        AudioManager manager = manager(context);
        AudioFocusRequest request = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_GAME)
                        .build())
                .setAcceptsDelayedFocusGain(true)
                .setOnAudioFocusChangeListener(change -> nativeChanged(number, change))
                .build();
        int answer = manager.requestAudioFocus(request);
        // A failed one too, or the manager would keep its listener.
        AudioFocusRequest over = request;
        if (answer != AudioManager.AUDIOFOCUS_REQUEST_FAILED) {
            over = current;
            current = request;
        }
        if (over != null) {
            manager.abandonAudioFocusRequest(over);
        }
        return answer;
    }

    /** Give the request in force back, if there is one. */
    public static synchronized void giveBack(Context context) {
        AudioFocusRequest request = current;
        current = null;
        if (request != null) {
            manager(context).abandonAudioFocusRequest(request);
        }
    }

    private static AudioManager manager(Context context) {
        return context.getSystemService(AudioManager.class);
    }

    /** On the UI thread, with one of {@code AudioManager.AUDIOFOCUS_*}. */
    private static native void nativeChanged(int number, int change);
}
