package dev.accreleus.photon;

import android.os.Build;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.security.keystore.KeyProperties;
import android.security.keystore.StrongBoxUnavailableException;
import android.util.Log;

import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.security.ProviderException;
import java.security.UnrecoverableKeyException;
import java.util.Arrays;

import javax.crypto.AEADBadTagException;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * AES-256-GCM under a key that never leaves the Android Keystore: all the cryptography of Photon's
 * secret storage. Files, names and what a failure means are the Rust side's
 * ({@code shells/photon/src/platform/android_vault.rs}), which calls it one method
 * at a time through {@code shells/photon/android/src/keystore.rs}.
 *
 * <p>Secrets are byte arrays, never Strings. The caller overwrites the ones it passes and the ones
 * it is given. No exception made here says anything of what it was given, and the log gets the class
 * of an exception only.
 */
public final class KeystoreVault {
    private static final String TAG = "PhotonKeystore";
    private static final String PROVIDER = "AndroidKeyStore";
    private static final String TRANSFORMATION = "AES/GCM/NoPadding";
    private static final int KEY_BITS = 256;
    private static final int IV_BYTES = 12;
    private static final int TAG_BITS = 128;

    private KeystoreVault() {}

    /**
     * No key has the name. Before Android 12 a Keystore that cannot be reached says the same
     * ({@link #absenceIsProof}).
     */
    static final class NoKeyException extends GeneralSecurityException {
        private static final long serialVersionUID = 1;
    }

    /** There was a key and it can never be used again ({@link #isLost}); it has been removed. */
    static final class LostKeyException extends GeneralSecurityException {
        private static final long serialVersionUID = 1;
    }

    /**
     * Encrypts {@code secret}, bound to {@code aad}: the IV the Keystore chose, the ciphertext and
     * the tag. Never makes a key ({@link #create}). Throws {@link NoKeyException} or
     * {@link LostKeyException} when there is none to use; anything else it throws is a Keystore
     * that could not answer this time, and has changed nothing.
     */
    public static byte[] seal(String alias, byte[] aad, byte[] secret)
            throws GeneralSecurityException, IOException {
        SecretKey key = find(alias);
        try {
            return encrypt(key, aad, secret);
        } catch (GeneralSecurityException | ProviderException error) {
            if (!isLost(error)) {
                throw error;
            }
            throw forget(alias, error);
        }
    }

    /**
     * Decrypts what {@link #seal} answered for the same {@code alias} and {@code aad}. Null when the
     * tag does not match: this key did not seal it, or not for this {@code aad}. Throws as
     * {@link #seal} does.
     */
    public static byte[] open(String alias, byte[] aad, byte[] sealed)
            throws GeneralSecurityException, IOException {
        SecretKey key = find(alias);
        try {
            Cipher cipher = Cipher.getInstance(TRANSFORMATION);
            cipher.init(
                    Cipher.DECRYPT_MODE, key, new GCMParameterSpec(TAG_BITS, sealed, 0, IV_BYTES));
            cipher.updateAAD(aad);
            return cipher.doFinal(sealed, IV_BYTES, sealed.length - IV_BYTES);
        } catch (AEADBadTagException changed) {
            // The key is good: it is this input that it did not seal.
            return null;
        } catch (GeneralSecurityException | ProviderException error) {
            if (!isLost(error)) {
                throw error;
            }
            throw forget(alias, error);
        }
    }

    private static byte[] encrypt(SecretKey key, byte[] aad, byte[] secret)
            throws GeneralSecurityException {
        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        cipher.init(Cipher.ENCRYPT_MODE, key);
        byte[] iv = cipher.getIV();
        if (iv == null || iv.length != IV_BYTES) {
            throw new GeneralSecurityException("the Keystore chose an IV of another length");
        }
        cipher.updateAAD(aad);
        byte[] body = cipher.doFinal(secret);
        byte[] sealed = Arrays.copyOf(iv, IV_BYTES + body.length);
        System.arraycopy(body, 0, sealed, IV_BYTES, body.length);
        return sealed;
    }

    /**
     * Whether {@link NoKeyException} proves that there is no key. From Android 12 the Keystore says
     * "not found" and nothing else that way. Before it, {@code getKey} also answers null when the
     * Keystore service cannot be reached or fails.
     */
    public static boolean absenceIsProof() {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.S;
    }

    private static SecretKey find(String alias) throws GeneralSecurityException, IOException {
        SecretKey key;
        try {
            key = (SecretKey) store().getKey(alias, null);
        } catch (UnrecoverableKeyException error) {
            if (!isLost(error)) {
                throw error;
            }
            throw forget(alias, error);
        }
        if (key == null) {
            throw new NoKeyException();
        }
        return key;
    }

    /**
     * Whether {@code error} says that the key can never be used again, so that what it sealed is
     * gone too. Only what Android says without doubt counts: taking a Keystore that is busy or
     * broken for a lost key would replace a good one, and lose every secret with it.
     *
     * <ul>
     *   <li>Any version: the key was invalidated ({@link KeyPermanentlyInvalidatedException}, or an
     *       {@link UnrecoverableKeyException} with no cause, which is how {@code getKey} says it).
     *   <li>Android 13 and later: the Keystore's own error code says the key is corrupted or does
     *       not exist, and that trying again will not help.
     * </ul>
     *
     * <p>A key blob the secure hardware rejects is not among them on any version: Android 13 and
     * later gives it {@code ERROR_KEYMINT_FAILURE}, which unrelated failures share, and earlier ones
     * have no public code. It stays an error.
     */
    static boolean isLost(Throwable error) {
        if (error instanceof UnrecoverableKeyException && error.getCause() == null) {
            return true;
        }
        for (Throwable cause = error; cause != null; cause = cause.getCause()) {
            if (cause instanceof KeyPermanentlyInvalidatedException) {
                return true;
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                    && cause instanceof android.security.KeyStoreException) {
                android.security.KeyStoreException reason =
                        (android.security.KeyStoreException) cause;
                int code = reason.getNumericErrorCode();
                return !reason.isTransientFailure()
                        && (code == android.security.KeyStoreException.ERROR_KEY_CORRUPTED
                                || code
                                        == android.security.KeyStoreException
                                                .ERROR_KEY_DOES_NOT_EXIST);
            }
        }
        return false;
    }

    /** Removes a lost key. One that will not go is replaced by the next {@link #create}. */
    private static LostKeyException forget(String alias, Exception why) {
        Log.w(TAG, "the Keystore key is lost: " + why.getClass().getName());
        try {
            store().deleteEntry(alias);
        } catch (GeneralSecurityException | IOException | ProviderException error) {
            Log.w(TAG, "the lost key was not removed: " + error.getClass().getName());
        }
        return new LostKeyException();
    }

    private static KeyStore store() throws GeneralSecurityException, IOException {
        KeyStore store = KeyStore.getInstance(PROVIDER);
        store.load(null);
        return store;
    }

    /**
     * Makes {@code alias}'s key, in place of any there, whose secrets are then gone: only for a name
     * known to have none. In a StrongBox if the device has one.
     */
    public static void create(String alias) throws GeneralSecurityException {
        try {
            generate(alias, true);
        } catch (StrongBoxUnavailableException none) {
            Log.i(TAG, "the key is not in a StrongBox: " + none.getClass().getName());
            generate(alias, false);
        }
    }

    private static void generate(String alias, boolean strongBox)
            throws GeneralSecurityException {
        KeyGenerator generator =
                KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER);
        // No setUserAuthenticationRequired: a sign-in is restored without asking for a finger or a
        // PIN. docs/security/android-secret-storage.md says what that leaves open.
        generator.init(
                new KeyGenParameterSpec.Builder(
                                alias,
                                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                        .setKeySize(KEY_BITS)
                        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                        .setRandomizedEncryptionRequired(true)
                        .setIsStrongBoxBacked(strongBox)
                        .build());
        generator.generateKey();
    }
}
