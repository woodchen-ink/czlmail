package net.czl.mail.core;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.os.Build;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HashSet;
import java.util.Set;
import java.util.TimeZone;
import org.json.JSONArray;
import org.json.JSONObject;

// Candidate-only package verification. The pins are generated from the
// reviewed release input, not configurable by installed WebViews.
public final class CzlRustStartup implements CzlRustFrameTransport.AuditedExport {
    private static final String APP = "net.czl.mail";
    private static final long EXPORT_BYTES_LIMIT = 384L << 20;
    private final String signerPin;
    private final String exportPin;
    private final String bootstrapPin;
    private final String boot;
    private final Context context;
    private final boolean ready;

    private CzlRustStartup(Context context, String signerPin, String exportPin, String bootstrapPin, String boot) {
        this.context = context.getApplicationContext();
        this.signerPin = signerPin;
        this.exportPin = exportPin;
        this.bootstrapPin = bootstrapPin;
        this.boot = boot;
        this.ready = true;
    }

    /** Read the signer and exact bundled export before creating a frame or opening user profile. */
    public static CzlRustStartup verify(
        Context caller, String pinnedSigner, String pinnedExport, String pinnedBootstrap
    ) throws Exception {
        if (!APP.equals(caller.getPackageName()) || !digestString(pinnedSigner) || !digestString(pinnedExport) || !digestString(pinnedBootstrap))
            throw new SecurityException("Android candidate identity not approved");
        if (!constant(pinnedSigner, signer(caller)))
            throw new SecurityException("Android candidate signer mismatch");

        JSONObject manifest = new JSONObject(new String(
            read(caller,"czl-original-manifest.json",8 << 20),StandardCharsets.UTF_8));
        String source = manifest.getString("source");
        JSONArray entries = manifest.getJSONArray("assets");
        if (!source.matches("[a-f0-9]{40}") || entries.length() < 2 || entries.length() > 20000 ||
            !constant(pinnedExport, manifest.getString("sha256"))) {
            throw new SecurityException("Android original export manifest mismatch");
        }
        MessageDigest root = MessageDigest.getInstance("SHA-256");
        root.update("czlmail-original-export-v1\0".getBytes(StandardCharsets.US_ASCII));
        root.update(source.getBytes(StandardCharsets.US_ASCII));
        long total = 0;
        String prior = "";
        boolean entry = false, next = false;
        Set<String> listed = new HashSet<>();
        for (int i = 0; i < entries.length(); i++) {
            JSONObject asset = entries.getJSONObject(i);
            String path = asset.getString("path");
            long size = asset.getLong("size");
            if (!safePath(path) || path.compareTo(prior) <= 0 || size < 0 ||
                size > EXPORT_BYTES_LIMIT || total > EXPORT_BYTES_LIMIT - size ||
                (path.endsWith(".html") && size > 4L << 20))
                throw new SecurityException("Android original export asset inventory mismatch");
            total += size;
            prior = path;
            listed.add(path);
            byte[] expected = unhex(asset.getString("sha256"));
            if (!MessageDigest.isEqual(expected, verifyAsset(caller,"public/"+path,size)))
                throw new SecurityException("Android original export asset digest mismatch");
            root.update(u64(path.length()));
            root.update(path.getBytes(StandardCharsets.US_ASCII));
            root.update(u64(size));
            root.update(expected);
            JSONArray scripts = asset.getJSONArray("inline_scripts");
            if (scripts.length() > 64 || (!path.endsWith(".html") && scripts.length() != 0))
                throw new SecurityException("Android original export script inventory mismatch");
            root.update(u64(scripts.length()));
            String prev = "";
            for (int n = 0; n < scripts.length(); n++) {
                String inline = scripts.getString(n);
                if (!inline.matches("[A-Za-z0-9+/]{43}=") || inline.compareTo(prev) <= 0 ||
                    android.util.Base64.decode(inline,android.util.Base64.NO_WRAP).length != 32)
                    throw new SecurityException("Android original export script hash mismatch");
                prev = inline;
                root.update(inline.getBytes(StandardCharsets.US_ASCII));
            }
            entry |= path.equals("index.html") && scripts.length() > 0;
            next |= path.startsWith("_next/static/") && path.endsWith(".js");
        }
        if (!entry || !next || !constant(pinnedExport, hex(root.digest())))
            throw new SecurityException("Android original export digest mismatch");
        checkDirectory(caller,"public","",listed,0);
        if (!listed.isEmpty()) throw new SecurityException("Android original asset set incomplete");
        byte[] script = read(caller,"czl-original-android-boot.js",64 << 10);
        if (!constant(pinnedBootstrap,hex(MessageDigest.getInstance("SHA-256").digest(script))))
            throw new SecurityException("Android candidate bootstrap digest mismatch");
        String boot = new String(script,StandardCharsets.UTF_8);
        return new CzlRustStartup(caller,pinnedSigner,pinnedExport,pinnedBootstrap,boot);
    }

    // The candidate flavor must provide this native approval record, never
    // the legacy profile config alone or an argument from the old page.
    public byte[] config(long generation, JSONArray approvedProviders) throws Exception {
        if (!ready || generation <= 0 || approvedProviders == null ||
            approvedProviders.length() == 0 || approvedProviders.length() > 16)
            throw new SecurityException("native provider approval missing");
        File container = new File(context.getApplicationInfo().dataDir).getCanonicalFile();
        String home = context.getFilesDir().getCanonicalPath();
        String cache = context.getCacheDir().getCanonicalPath();
        return new JSONObject().put("package", APP).put("signingSha256", signerPin).put("exportSha256", exportPin)
            .put("bootstrapSha256",bootstrapPin).put("container",container.getPath()).put("home", home).put("cache", cache).put("temporary", cache)
            .put("timezone", TimeZone.getDefault().getID()).put("candidateOnly",true)
            .put("generation",generation).put("providers", approvedProviders)
            .toString().getBytes(StandardCharsets.UTF_8);
    }

    @Override public boolean originalAuditMatches() { return ready; }
    @Override public String preload() { return boot; }

    private static String signer(Context c) throws Exception {
        PackageManager pm = c.getPackageManager();
        Signature[] signatures;
        if (Build.VERSION.SDK_INT >= 28) {
            PackageInfo item = pm.getPackageInfo(APP, PackageManager.GET_SIGNING_CERTIFICATES);
            if (item.signingInfo == null || item.signingInfo.hasMultipleSigners()) throw new SecurityException("ambiguous signer");
            signatures = item.signingInfo.getApkContentsSigners();
        } else {
            PackageInfo item = pm.getPackageInfo(APP, PackageManager.GET_SIGNATURES);
            signatures = item.signatures;
        }
        if (signatures == null || signatures.length != 1) throw new SecurityException("ambiguous signer");
        return hex(MessageDigest.getInstance("SHA-256").digest(signatures[0].toByteArray()));
    }
    private static boolean constant(String a, String b) {
        return MessageDigest.isEqual(a.getBytes(StandardCharsets.US_ASCII),b.getBytes(StandardCharsets.US_ASCII));
    }
    private static boolean digestString(String s) { return s != null && s.matches("[a-f0-9]{64}"); }
    private static byte[] u64(long n) { return ByteBuffer.allocate(8).putLong(n).array(); }
    private static byte[] unhex(String value) {
        if (!digestString(value)) throw new SecurityException("invalid digest");
        byte[] b = new byte[32];
        for (int i = 0; i < b.length; i++) b[i] = (byte)Integer.parseInt(value.substring(i*2,i*2+2),16);
        return b;
    }
    private static String hex(byte[] b) {
        StringBuilder s = new StringBuilder(b.length * 2);
        for (byte x : b) {
            int v = x & 255;
            s.append(Character.forDigit(v >>> 4,16)).append(Character.forDigit(v & 15,16));
        }
        return s.toString();
    }
    private static boolean safePath(String asset) {
        if (asset.isEmpty() || asset.length() > 512) return false;
        for (String p : asset.split("/",-1))
            if (p.equals(".") || p.equals("..") || !p.matches("[-._@+A-Za-z0-9]+")) return false;
        return true;
    }
    private static void checkDirectory(Context c,String directory,String relative,Set<String> listed,int depth) throws Exception {
        if (depth>64) throw new SecurityException("Android asset nesting too deep");
        String[] children = c.getAssets().list(directory);
        if (children == null || children.length == 0) {
            if (relative.isEmpty() || !listed.remove(relative))
                throw new SecurityException("unapproved Android origin resource");
            return;
        }
        for (String child : children) {
            String path = relative.isEmpty() ? child : relative + "/" + child;
            if (!safePath(path)) throw new SecurityException("unapproved Android origin path");
            checkDirectory(c,directory + "/" + child,path,listed,depth+1);
        }
    }
    private static byte[] read(Context c,String path,int maximum) throws Exception {
        try (InputStream in = c.getAssets().open(path); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] block = new byte[8192];
            for (int n; (n=in.read(block))!=-1;) {
                if (out.size()+n > maximum) throw new SecurityException("Android asset too large");
                out.write(block,0,n);
            }
            return out.toByteArray();
        }
    }
    private static byte[] verifyAsset(Context c,String path,long length) throws Exception {
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        long total = 0;
        try (InputStream in = c.getAssets().open(path)) {
            byte[] block = new byte[8192];
            for (int n; (n=in.read(block))!=-1;) {
                total += n;
                if (total > length) throw new SecurityException("Android asset length mismatch");
                digest.update(block,0,n);
            }
        }
        if (total != length) throw new SecurityException("Android asset length mismatch");
        return digest.digest();
    }
}

