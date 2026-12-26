package dev.accreleus.photon;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Build;
import android.os.Bundle;
import android.security.keystore.KeyInfo;
import android.security.keystore.KeyProperties;

import java.lang.reflect.Constructor;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.InvalidKeyException;
import java.security.KeyStore;
import java.security.ProviderException;
import java.security.UnrecoverableKeyException;
import java.util.Arrays;

import javax.crypto.Cipher;
import javax.crypto.SecretKey;
import javax.crypto.SecretKeyFactory;

/**
 * {@link KeystoreVault} against this device's Keystore, with no test library: {@code am instrument
 * -w --no-hidden-api-checks <test package>/dev.accreleus.photon.KeystoreChecks} runs the checks
 * under a key of their own and prints one line for each. (The flag lets one check make the
 * Keystore's own exceptions, whose constructor is not public.) {@code -e forget <alias>} deletes that key instead: what losing the
 * app's own does to it is then seen in the app ({@code shells/photon/android/README.md}).
 */
public final class KeystoreChecks extends Instrumentation {
    private static final String ALIAS = "dev.accreleus.photon.checks";
    private static final String OTHER = "dev.accreleus.photon.checks.other";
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
            store().deleteEntry(OTHER);
            return findsNoKey() && !store().containsAlias(ALIAS);
        });
        check("no key is proof from Android 12 on, and only there", () ->
                KeystoreVault.absenceIsProof() == Build.VERSION.SDK_INT >= 31);
        check("opens what it sealed", () -> {
            KeystoreVault.create(ALIAS);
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
        check("making another key leaves this one alone", () -> {
            byte[] sealed = KeystoreVault.seal(ALIAS, AAD, SECRET);
            KeystoreVault.create(OTHER);
            return KeystoreVault.open(OTHER, AAD, sealed) == null
                    && Arrays.equals(SECRET, KeystoreVault.open(ALIAS, AAD, sealed));
        });
        check("a deleted key is no key, and a new one opens nothing of the old one's", () -> {
            byte[] before = KeystoreVault.seal(ALIAS, AAD, SECRET);
            store().deleteEntry(ALIAS);
            if (!findsNoKey()) {
                return false;
            }
            KeystoreVault.create(ALIAS);
            byte[] after = KeystoreVault.seal(ALIAS, AAD, SECRET);
            return KeystoreVault.open(ALIAS, AAD, before) == null
                    && Arrays.equals(SECRET, KeystoreVault.open(ALIAS, AAD, after));
        });
        // Android 9 to 11 says it with a plain InvalidKeyException, as it does much else, so there
        // it stays an error.
        check("a key deleted while it is held is lost from Android 12 on", () -> {
            SecretKey held = (SecretKey) store().getKey(ALIAS, null);
            store().deleteEntry(ALIAS);
            try {
                Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.ENCRYPT_MODE, held);
                cipher.doFinal(SECRET);
                return false;
            } catch (GeneralSecurityException | ProviderException error) {
                report.append("  (").append(error.getClass().getName()).append(")\n");
                return KeystoreVault.isLost(error)
                        == (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S);
            }
        });
        check("only a corrupted or missing key is lost, not a Keystore that fails", () -> {
            // keystore2's ResponseCode and KeyMint's ErrorCode. Android 9 to 12 has no public code
            // to tell them apart, so there none of them is. A rejected key blob shares its public
            // code with unrelated KeyMint failures, so it is not one either.
            boolean told = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU;
            int[] lost = {7 /* KEY_NOT_FOUND */, 8 /* VALUE_CORRUPTED */};
            int[] failing = {
                2 /* LOCKED */, 4 /* SYSTEM_ERROR */, 6 /* PERMISSION_DENIED */,
                -31 /* TOO_MANY_OPERATIONS */, -33 /* INVALID_KEY_BLOB */,
                -49 /* SECURE_HW_COMMUNICATION_FAILED */
            };
            boolean right = true;
            for (int code : lost) {
                right &= told == saysLost(code);
            }
            for (int code : failing) {
                right &= !saysLost(code);
            }
            return right
                    && KeystoreVault.isLost(new UnrecoverableKeyException("invalidated"))
                    && !KeystoreVault.isLost(new ProviderException("busy"))
                    && !KeystoreVault.isLost(new InvalidKeyException("Keystore operation failed"));
        });
        check("leaves no key behind", () -> {
            store().deleteEntry(ALIAS);
            store().deleteEntry(OTHER);
            return !store().containsAlias(ALIAS) && !store().containsAlias(OTHER);
        });
    }

    /** Sealing and opening both say that {@link #ALIAS} has no key, and neither makes one. */
    private static boolean findsNoKey() throws Exception {
        boolean seal = false;
        boolean open = false;
        try {
            KeystoreVault.seal(ALIAS, AAD, SECRET);
        } catch (KeystoreVault.NoKeyException none) {
            seal = true;
        }
        try {
            KeystoreVault.open(ALIAS, AAD, new byte[40]);
        } catch (KeystoreVault.NoKeyException none) {
            open = true;
        }
        return seal && open;
    }

    /** Whether the vault takes the Keystore's error {@code code} for a lost key, in both places. */
    private boolean saysLost(int code) throws Exception {
        Constructor<?> constructor = Class.forName("android.security.KeyStoreException")
                .getDeclaredConstructor(int.class, String.class);
        constructor.setAccessible(true);
        Throwable reason = (Throwable) constructor.newInstance(code, "check");
        boolean found = KeystoreVault.isLost(
                new UnrecoverableKeyException("Failed to obtain information about key")
                        .initCause(reason));
        boolean used = KeystoreVault.isLost(new InvalidKeyException("operation failed", reason));
        if (found != used) {
            throw new IllegalStateException("getKey and init disagree about " + code);
        }
        return found;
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
