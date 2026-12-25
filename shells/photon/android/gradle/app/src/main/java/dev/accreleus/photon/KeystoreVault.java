package dev.accreleus.photon;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.security.keystore.KeyProperties;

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
 * ({@code shells/photon/src/platform/android_vault.rs}), which calls these two methods, one at a
 * time, through {@code shells/photon/android/src/keystore.rs}.
 *
 * <p>Secrets are byte arrays, never Strings. The caller overwrites the ones it passes and the ones
 * it is given. No exception made here says anything of what it was given.
 */
public final class KeystoreVault {
    private static final String PROVIDER = "AndroidKeyStore";
    private static final String TRANSFORMATION = "AES/GCM/NoPadding";
    private static final int KEY_BITS = 256;
    private static final int IV_BYTES = 12;
    private static final int TAG_BITS = 128;

    private KeystoreVault() {}

    /**
     * Encrypts {@code secret}, bound to {@code aad}: the IV the Keystore chose, the ciphertext and
     * the tag. Makes the key on first use, and again when the one there is invalidated.
     */
    public static byte[] seal(String alias, byte[] aad, byte[] secret)
            throws GeneralSecurityException, IOException {
        SecretKey key = find(alias);
        if (key == null) {
            key = create(alias);
        }
        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        try {
            cipher.init(Cipher.ENCRYPT_MODE, key);
        } catch (KeyPermanentlyInvalidatedException invalidated) {
            cipher.init(Cipher.ENCRYPT_MODE, create(alias));
        }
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
     * Decrypts what {@link #seal} answered for the same {@code alias} and {@code aad}. Null when
     * it can never be opened again: the key is gone or invalidated, or the tag does not match.
     * Throws when the Keystore could not answer this time.
     */
    public static byte[] open(String alias, byte[] aad, byte[] sealed)
            throws GeneralSecurityException, IOException {
        SecretKey key = find(alias);
        if (key == null) {
            return null;
        }
        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        try {
            cipher.init(
                    Cipher.DECRYPT_MODE, key, new GCMParameterSpec(TAG_BITS, sealed, 0, IV_BYTES));
            cipher.updateAAD(aad);
            return cipher.doFinal(sealed, IV_BYTES, sealed.length - IV_BYTES);
        } catch (KeyPermanentlyInvalidatedException | AEADBadTagException lost) {
            return null;
        }
    }

    /** The key, or null when there is none that can ever be used. */
    private static SecretKey find(String alias) throws GeneralSecurityException, IOException {
        KeyStore store = KeyStore.getInstance(PROVIDER);
        store.load(null);
        try {
            return (SecretKey) store.getKey(alias, null);
        } catch (UnrecoverableKeyException error) {
            // Android gives an invalidated key no cause. With one, the Keystore failed to answer,
            // and taking that for a lost key would replace a good one.
            if (error.getCause() == null) {
                return null;
            }
            throw error;
        }
    }

    /** A new key under {@code alias}, in place of any there: in a StrongBox if the device has one. */
    private static SecretKey create(String alias) throws GeneralSecurityException {
        try {
            return generate(alias, true);
        } catch (ProviderException noStrongBox) {
            // StrongBoxUnavailableException, or what some devices throw for it.
            return generate(alias, false);
        }
    }

    private static SecretKey generate(String alias, boolean strongBox)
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
        return generator.generateKey();
    }
}
