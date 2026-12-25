package dev.accreleus.photon;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import android.security.keystore.KeyInfo;
import android.security.keystore.KeyProperties;

import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.Arrays;

import javax.crypto.SecretKey;
import javax.crypto.SecretKeyFactory;

/**
 * {@link KeystoreVault} against this device's Keystore, with no test library: {@code am instrument
 * -w <test package>/dev.accreleus.photon.KeystoreChecks} runs the checks under a key of their own
 * and prints one line for each. {@code -e forget <alias>} deletes that key instead: what losing the
 * app's own does to it is then seen in the app ({@code shells/photon/android/README.md}).
 */
public final class KeystoreChecks extends Instrumentation {
    private static final String ALIAS = "dev.accreleus.photon.checks";
    private static final byte[] AAD = bytes("photon-vault/token/server-1");
    private static final byte[] SECRET = bytes("correct horse battery staple");

    private final StringBuilder report = new StringBuilder();
    private boolean failed;
    private String forget;

    private interface Check {
        boolean holds() throws Exception;
    }

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        forget = arguments.getString("forget");
        start();
    }

    @Override
    public void onStart() {
        if (forget != null) {
            check("forgot the key " + forget, () -> {
                boolean there = store().containsAlias(forget);
                store().deleteEntry(forget);
                return there && !store().containsAlias(forget);
            });
        } else {
            keystoreChecks();
        }
        Bundle results = new Bundle();
        results.putString(REPORT_KEY_STREAMRESULT, "\n" + report + (failed ? "FAILED" : "OK") + "\n");
        finish(failed ? Activity.RESULT_CANCELED : Activity.RESULT_OK, results);
    }

    private void keystoreChecks() {
        check("starts with no key", () -> {
            store().deleteEntry(ALIAS);
            return KeystoreVault.open(ALIAS, AAD, new byte[40]) == null
                    && !store().containsAlias(ALIAS);
        });
        check("opens what it sealed", () -> {
            byte[] sealed = KeystoreVault.seal(ALIAS, AAD, SECRET);
            return sealed.length == 12 + SECRET.length + 16
                    && Arrays.equals(SECRET, KeystoreVault.open(ALIAS, AAD, sealed));
        });
        check("an empty secret is a secret", () ->
                KeystoreVault.open(ALIAS, AAD, KeystoreVault.seal(ALIAS, AAD, new byte[0])).length
                        == 0);
        check("never uses an IV twice", () -> {
            byte[] one = KeystoreVault.seal(ALIAS, AAD, SECRET);
            byte[] two = KeystoreVault.seal(ALIAS, AAD, SECRET);
            return !Arrays.equals(Arrays.copyOf(one, 12), Arrays.copyOf(two, 12));
        });
        check("another item's associated data does not open it", () ->
                KeystoreVault.open(
                                ALIAS,
                                bytes("photon-vault/token/server-2"),
                                KeystoreVault.seal(ALIAS, AAD, SECRET))
                        == null);
        check("one changed byte does not open, wherever it is", () -> {
            byte[] sealed = KeystoreVault.seal(ALIAS, AAD, SECRET);
            for (int at : new int[] {0, 11, 12, 12 + SECRET.length, sealed.length - 1}) {
                byte[] damaged = sealed.clone();
                damaged[at] ^= 1;
                if (KeystoreVault.open(ALIAS, AAD, damaged) != null) {
                    return false;
                }
            }
            return true;
        });
        check("the key is AES-256 for GCM and cannot be exported", () -> {
            SecretKey key = (SecretKey) store().getKey(ALIAS, null);
            KeyInfo info = (KeyInfo) SecretKeyFactory
                    .getInstance(key.getAlgorithm(), "AndroidKeyStore")
                    .getKeySpec(key, KeyInfo.class);
            report.append("  (in secure hardware: ")
                    .append(info.isInsideSecureHardware())
                    .append(")\n");
            return key.getEncoded() == null
                    && info.getKeySize() == 256
                    && Arrays.equals(
                            info.getBlockModes(), new String[] {KeyProperties.BLOCK_MODE_GCM})
                    && !info.isUserAuthenticationRequired();
        });
        check("a deleted key opens nothing, and the next secret makes a new one", () -> {
            byte[] before = KeystoreVault.seal(ALIAS, AAD, SECRET);
            store().deleteEntry(ALIAS);
            if (KeystoreVault.open(ALIAS, AAD, before) != null) {
                return false;
            }
            byte[] after = KeystoreVault.seal(ALIAS, AAD, SECRET);
            return KeystoreVault.open(ALIAS, AAD, before) == null
                    && Arrays.equals(SECRET, KeystoreVault.open(ALIAS, AAD, after));
        });
        check("leaves no key behind", () -> {
            store().deleteEntry(ALIAS);
            return !store().containsAlias(ALIAS);
        });
    }

    private void check(String name, Check check) {
        String outcome;
        try {
            outcome = check.holds() ? "ok" : "FAILED";
        } catch (Exception error) {
            outcome = "FAILED (" + error.getClass().getName() + ")";
        }
        failed |= !outcome.equals("ok");
        report.append(outcome).append(": ").append(name).append('\n');
    }

    private static KeyStore store() throws Exception {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        return store;
    }

    private static byte[] bytes(String text) {
        return text.getBytes(StandardCharsets.UTF_8);
    }
}
