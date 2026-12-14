package net.czl.mail.core;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.webkit.WebView;
import org.json.JSONArray;

// Candidate launch owner. No call is made by the released MainActivity;
// an explicitly selected and separately signed Rust build must use this
// object instead of registering the old CzlCore Capacitor plugin.
public final class CzlRustCandidateApp {
    public interface ApprovedNativeSetup {
        // Supplies values from the audited build configuration and the
        // native, owner-approved HTTPS server configuration, not window JS.
        String signerSha256();
        String manifestSha256();
        String bootstrapSha256();
        JSONArray approvedProviders();
        long processGeneration();
        CzlRustNative.Picker platformPicker();
    }
    public interface Ready {
        void opened(CzlRustCandidateApp owner);
        void refused();
    }
    private final CzlRustStartup assets;
    private final CzlRustNative nativeCore;
    private CzlRustAndroidWindow window;

    private CzlRustCandidateApp(CzlRustStartup assets,CzlRustNative nativeCore) {
        this.assets=assets;
        this.nativeCore=nativeCore;
    }

    /** APK/audit and credential restore do not run on the main WebView thread. */
    public static void start(Context context,ApprovedNativeSetup setup,Ready reply) {
        Context app=context.getApplicationContext();
        Handler main=new Handler(Looper.getMainLooper());
        new Thread(() -> {
            try {
                CzlRustStartup verified=CzlRustStartup.verify(app,setup.signerSha256(),
                    setup.manifestSha256(),setup.bootstrapSha256());
                long generation=setup.processGeneration();
                CzlRustNative core=new CzlRustNative(app,generation,setup.platformPicker());
                core.start(verified.config(generation,setup.approvedProviders()));
                CzlRustCandidateApp result=new CzlRustCandidateApp(verified,core);
                main.post(() -> reply.opened(result));
            } catch (Exception failure) {
                // Never fall back to launching Go against this candidate's
                // profile or show provider/credential details on failure.
                main.post(reply::refused);
            }
        },"czl-android-rust-candidate").start();
    }

    public void mountOriginal(WebView view) {
        if (Looper.myLooper()!=Looper.getMainLooper()) throw new IllegalStateException("UI ownership required");
        unmountOriginal();
        CzlRustAndroidWindow prepared=new CzlRustAndroidWindow(view,nativeCore,assets);
        try {
            prepared.open();
            window=prepared;
        } catch (RuntimeException error) {
            prepared.close();
            throw error;
        }
    }
    public void resume() {
        CzlRustAndroidWindow current=window;
        if (current!=null) current.resume();
    }
    public void unmountOriginal() {
        if (Looper.myLooper()!=Looper.getMainLooper()) throw new IllegalStateException("UI ownership required");
        CzlRustAndroidWindow was=window;
        window=null;
        if (was!=null) was.close();
    }
}

