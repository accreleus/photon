package dev.accreleus.photon;

import android.media.MediaCodecInfo;
import android.media.MediaCodecInfo.CodecCapabilities;
import android.media.MediaCodecInfo.CodecProfileLevel;
import android.media.MediaCodecInfo.VideoCapabilities;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Build;
import android.util.Log;

import java.util.LinkedHashSet;
import java.util.Set;

/**
 * What {@link MediaCodecList} says of the H.264 and H.265 decoders, for the Rust side, which calls it
 * through {@code shells/photon/android/src/decoders.rs}. Which one is used is decided in core
 * ({@code core/src/capability/android.rs}); a line's fields are {@code AndroidDecoderInfo::from_line}'s.
 */
public final class DecoderList {
    private static final String TAG = "PhotonDecoders";
    /**
     * The sizes core asks about, in its order ({@code capability::android::HEIGHTS}). A test of core's
     * reads this line and the next.
     */
    private static final int[][] SIZES = {{1920, 1080}, {1280, 720}};
    private static final int RATE = 60;

    private DecoderList() {}

    /** One line for each decoder and type, in the system's order. */
    public static String list() {
        StringBuilder lines = new StringBuilder();
        for (MediaCodecInfo codec : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (codec.isEncoder()) {
                continue;
            }
            for (String type : codec.getSupportedTypes()) {
                boolean avc = type.equalsIgnoreCase(MediaFormat.MIMETYPE_VIDEO_AVC);
                if (!avc && !type.equalsIgnoreCase(MediaFormat.MIMETYPE_VIDEO_HEVC)) {
                    continue;
                }
                try {
                    lines.append(line(codec, type, avc)).append('\n');
                } catch (RuntimeException error) {
                    // One entry that a vendor got wrong hides no other.
                    Log.w(TAG, codec.getName() + " is left out: " + error.getClass().getName());
                }
            }
        }
        return lines.toString();
    }

    private static String line(MediaCodecInfo codec, String type, boolean avc) {
        CodecCapabilities can = codec.getCapabilitiesForType(type);
        VideoCapabilities video = can.getVideoCapabilities();
        StringBuilder line = new StringBuilder(codec.getName());
        line.append('\t').append(Build.VERSION.SDK_INT >= 29 ? codec.getCanonicalName() : "");
        line.append('\t').append(type);
        // Before Android 10 only the name tells, and core reads it.
        line.append('\t');
        if (Build.VERSION.SDK_INT >= 29) {
            line.append(codec.isHardwareAccelerated() ? '1' : '0');
        }
        for (int[] size : SIZES) {
            // Android says no to a size that is not a multiple of the alignment. A stream's picture is
            // coded in whole blocks and cropped (H.264's 1080 lines as 1088), so that is no obstacle.
            int width = roundedUp(size[0], video.getWidthAlignment());
            int height = roundedUp(size[1], video.getHeightAlignment());
            flag(line, video.isSizeSupported(width, height));
            flag(line, video.areSizeAndRateSupported(width, height, RATE));
        }
        flag(line, Build.VERSION.SDK_INT >= 30
                && can.isFeatureSupported(CodecCapabilities.FEATURE_LowLatency));
        Set<String> profiles = new LinkedHashSet<>();
        boolean tenBit = false;
        for (CodecProfileLevel listed : can.profileLevels) {
            if (avc) {
                switch (listed.profile) {
                    // A decoder of the baseline profile decodes its constrained form.
                    case CodecProfileLevel.AVCProfileBaseline:
                    case CodecProfileLevel.AVCProfileConstrainedBaseline:
                        profiles.add("constrained-baseline");
                        break;
                    case CodecProfileLevel.AVCProfileMain:
                        profiles.add("main");
                        break;
                    case CodecProfileLevel.AVCProfileHigh:
                        profiles.add("high");
                        break;
                    case CodecProfileLevel.AVCProfileHigh10:
                        tenBit = true;
                        break;
                    default:
                        break;
                }
            } else {
                tenBit |= listed.profile == CodecProfileLevel.HEVCProfileMain10
                        || listed.profile == CodecProfileLevel.HEVCProfileMain10HDR10
                        || listed.profile == CodecProfileLevel.HEVCProfileMain10HDR10Plus;
            }
        }
        flag(line, tenBit);
        return line.append('\t').append(String.join(",", profiles)).toString();
    }

    private static void flag(StringBuilder line, boolean on) {
        line.append('\t').append(on ? '1' : '0');
    }

    private static int roundedUp(int side, int alignment) {
        return (side + alignment - 1) / alignment * alignment;
    }
}
