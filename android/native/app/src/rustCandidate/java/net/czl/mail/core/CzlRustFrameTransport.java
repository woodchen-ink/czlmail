package net.czl.mail.core;

import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.webkit.WebView;
import androidx.webkit.JavaScriptReplyProxy;
import androidx.webkit.ScriptHandler;
import androidx.webkit.WebMessageCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.Collections;
import java.util.Set;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import org.json.JSONArray;
import org.json.JSONObject;

// Candidate-only Android source set, not the currently shipped Capacitor
// plugin. Never keep the old unrestricted CzlCore plugin registered beside
// this route. Default Android entry points do not reference this class.
public final class CzlRustFrameTransport implements AutoCloseable {
    private static final String CHANNEL = "czlOriginalNative";
    private static final String ORIGIN = "https://localhost";
    private static final Set<String> RULE = Collections.singleton(ORIGIN);
    private static final int MAX_WIRE = 36 * 1024 * 1024 + 4096;

    public interface NativeOwner {
        // The JNI/native wrapper binds this exact view/epoch to the Rust
        // worker before dispatch. A Boolean supplied from JavaScript is
        // never a source of proof.
        long nextEpoch();
        void bind(long epoch, byte[] opaqueNonce);
        String call(long epoch, byte[] opaqueNonce, String method, String jsonArgs);
        void revoke(long epoch);
        default void drain(long epoch, byte[] opaqueNonce) {}
    }
    public interface AuditedExport {
        // The packaging owner validates the baked immutable manifest/assets.
        // "The URL is localhost" cannot provide this evidence.
        boolean originalAuditMatches();
        String preload();
    }

    private static final class Document {
        final long epoch;
        final byte[] nonce;
        final String text;
        final AtomicBoolean alive = new AtomicBoolean(true);
        boolean started;
        boolean committed;
        JavaScriptReplyProxy reply;

        Document(long epoch, SecureRandom random) {
            this.epoch = epoch;
            nonce = new byte[32];
            random.nextBytes(nonce);
            text = android.util.Base64.encodeToString(nonce,
                android.util.Base64.NO_WRAP | android.util.Base64.NO_PADDING | android.util.Base64.URL_SAFE);
        }
    }

    private final WebView view;
    private final NativeOwner owner;
    private final AuditedExport export;
    private final SecureRandom random = new SecureRandom();
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final ThreadPoolExecutor calls = new ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS,
        new ArrayBlockingQueue<>(32), new ThreadPoolExecutor.AbortPolicy());
    private final ThreadPoolExecutor controls = new ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS,
        new ArrayBlockingQueue<>(8), new ThreadPoolExecutor.AbortPolicy());
    private Document document;
    private ScriptHandler script;
    private boolean closed;

    public CzlRustFrameTransport(WebView view, NativeOwner owner, AuditedExport export) {
        requireUi();
        if (!export.originalAuditMatches() ||
            !WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER) ||
            !WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
            throw new IllegalStateException("Verified original Android WebView unavailable");
        }
        this.view = view;
        this.owner = owner;
        this.export = export;
        WebViewCompat.addWebMessageListener(view, CHANNEL, RULE, this::message);
    }

    private static void requireUi() {
        if (Looper.myLooper() != Looper.getMainLooper())
            throw new IllegalStateException("native WebView state belongs to the UI thread");
    }

    // Called before the candidate launcher navigates to the ORIGINAL bundled
    // entry point. Repeated reload, app/frame swaps, or redirect require a
    // new preparation by the package owner, not a renderer request.
    public void prepareTopDocument() {
        requireUi();
        if (closed || !export.originalAuditMatches())
            throw new IllegalStateException("Original Android export unavailable");
        retireCurrent();
        Document lease = new Document(owner.nextEpoch(), random);
        try {
            String preload = export.preload();
            if (preload == null || preload.length() > 64 * 1024 ||
                !preload.contains("__CZL_ANDROID_ORIGINAL_NONCE__")) {
                throw new IllegalStateException("Original Android bootstrap unavailable");
            }
            script = WebViewCompat.addDocumentStartJavaScript(view,
                preload.replace("__CZL_ANDROID_ORIGINAL_NONCE__", lease.text), RULE);
            document = lease;
            owner.bind(lease.epoch, lease.nonce.clone());
        } catch (RuntimeException error) {
            retireCurrent();
            throw error;
        }
    }

    public void onTopNavigationStarted(String url) {
        requireUi();
        Document current = document;
        if (current == null || current.started || !entry(url)) {
            retireCurrent();
            return;
        }
        current.started = true;
    }

    public void onTopNavigationCommitted(String url) {
        requireUi();
        Document current=document;
        if (current==null || !current.started || !entry(url)) {retireCurrent(); return;}
        current.committed=true;
    }
    public void onTopNavigationFailedOrDetached() {
        requireUi();
        retireCurrent();
    }

    private boolean valid(Document doc) {
        return !closed && document == doc && doc.alive.get() && doc.started && doc.committed &&
            currentEntry(view.getUrl()) && export.originalAuditMatches();
    }

    private void message(WebView actual, WebMessageCompat packet, Uri sender, boolean mainFrame,
                         JavaScriptReplyProxy reply) {
        requireUi();
        Document lease = document;
        // Both frame and origin come directly from AndroidX WebKit native
        // sender metadata. No "top" field in the Web payload is consulted.
        if (lease == null || actual != view || !mainFrame || sender == null ||
            !origin(sender) || !lease.alive.get()) return;
        String data = packet.getData();
        if (data == null || data.length() > MAX_WIRE) return;
        try {
            JSONObject msg = new JSONObject(data);
            String nonce = msg.getString("nonce");
            if (nonce.length() != 43 || !MessageDigest.isEqual(
                    nonce.getBytes(StandardCharsets.US_ASCII),
                    lease.text.getBytes(StandardCharsets.US_ASCII))) return;
            String token = msg.getString("id");
            if (!token.matches("[0-9]{1,16}")) return;
            if (!valid(lease)) {
                // No request was enqueued. Only the source-proven early
                // document sees this bounded-loading status.
                if (!lease.committed) reply.postMessage(new JSONObject().put("id",token).put("loading",true).toString());
                return;
            }
            String op = msg.getString("method");
            if (!op.matches("[A-Za-z][A-Za-z0-9_]{0,79}")) return;
            String args = msg.getString("args");
            int cap = op.equals("AddNoteAttachment") ? 36 << 20 : 4 << 20;
            if (args.getBytes(StandardCharsets.UTF_8).length > cap) return;
            if (lease.reply == null) lease.reply = reply;
            else lease.reply = reply;
            try {
                ThreadPoolExecutor lane = op.equals("CancelSignIn") || op.equals("SignOut") || op.equals("SignOutOf") ? controls : calls;
                lane.execute(() -> {
                    if (!lease.alive.get()) return;
                    String result;
                    String nativeError = null;
                    try {
                        result = owner.call(lease.epoch, lease.nonce.clone(), op, args);
                    } catch (CzlRustNative.NativeCallProblem error) {
                        result = null;
                        nativeError = error.getMessage();
                    } catch (RuntimeException error) {
                        result = null;
                    }
                    final String payload = result;
                    final String error = nativeError;
                    if (lease.alive.get()) owner.drain(lease.epoch,lease.nonce.clone());
                    ui.post(() -> {
                        if (!valid(lease)) return;
                        JSONObject out = new JSONObject();
                        try {
                            out.put("id", token);
                            if (payload == null) out.put("error", error == null ? "native method unavailable" : error);
                            else out.put("result", payload);
                            reply.postMessage(out.toString());
                        } catch (Exception ignored) {
                            // Never print user or method data to logcat.
                        }
                    });
                });
            } catch (java.util.concurrent.RejectedExecutionException full) {
                reply.postMessage(new JSONObject().put("id", token).put("error", "native queue busy").toString());
            }
        } catch (Exception refused) {
            // Ignore malformed/untrusted messages without returning state.
        }
    }

    public void postEvent(long epoch, String event, JSONArray arguments) {
        requireUi();
        Document lease = document;
        if (lease == null || lease.epoch != epoch || !valid(lease) || lease.reply == null) return;
        if (!event.equals("mail:changed") && !event.equals("pim:changed") &&
            !event.equals("session:accounts-changed") && !event.equals("notes:changed")) return;
        try {
            lease.reply.postMessage(new JSONObject().put("event", event)
                .put("args", arguments.toString()).toString());
        } catch (Exception ignored) {
            // No fallback script eval into whichever document is now open.
        }
    }

    private void retireCurrent() {
        Document old = document;
        document = null;
        if (old != null) {
            old.alive.set(false);
            owner.revoke(old.epoch);
        }
        if (script != null) {
            script.remove();
            script = null;
        }
        calls.getQueue().clear();
        controls.getQueue().clear();
    }

    private static boolean origin(Uri uri) {
        return "https".equals(uri.getScheme()) && "localhost".equals(uri.getHost()) &&
            (uri.getPort() == -1 || uri.getPort() == 443) && uri.getEncodedUserInfo() == null;
    }
    private static boolean currentEntry(String url) {
        if (url == null) return false;
        Uri parsed=Uri.parse(url);
        if (!origin(parsed)) return false;
        String path=parsed.getEncodedPath();
        return "".equals(path)||"/".equals(path)||"/index.html".equals(path);
    }
    private static boolean entry(String url) {
        if (url == null) return false;
        Uri parsed = Uri.parse(url);
        if (!origin(parsed) || parsed.getEncodedQuery() != null || parsed.getEncodedFragment() != null)
            return false;
        String path = parsed.getEncodedPath();
        return "".equals(path) || "/".equals(path) || "/index.html".equals(path);
    }

    @Override public void close() {
        requireUi();
        if (closed) return;
        closed = true;
        retireCurrent();
        WebViewCompat.removeWebMessageListener(view, CHANNEL);
        calls.shutdownNow();
        controls.shutdownNow();
    }
}

