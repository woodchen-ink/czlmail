package net.czl.mail.core;

import android.annotation.SuppressLint;
import android.graphics.Bitmap;
import android.net.Uri;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

// The separate candidate Activity can supply a trusted WebView and start
// this window only after CzlRustStartup and its Rust backend are ready.
// No behavior of the shipped MainActivity is changed by this class.
public final class CzlRustAndroidWindow implements AutoCloseable {
    private final WebView view;
    private final CzlRustNative runtime;
    private final CzlRustFrameTransport framed;
    private boolean loaded;

    @SuppressLint("SetJavaScriptEnabled")
    public CzlRustAndroidWindow(WebView view,CzlRustNative launched,CzlRustStartup assets) {
        this.view=view;
        runtime=launched;
        framed=new CzlRustFrameTransport(view,runtime,assets);
        runtime.bindFrameTransport(framed);
        WebSettings settings=view.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setAllowFileAccessFromFileURLs(false);
        settings.setAllowUniversalAccessFromFileURLs(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setSupportMultipleWindows(false);
        settings.setJavaScriptCanOpenWindowsAutomatically(false);
        view.setWebChromeClient(new WebChromeClient());
        view.setWebViewClient(new WebViewClient() {
            @Override public void onPageStarted(WebView sender,String url,Bitmap icon) {
                if (sender==view) framed.onTopNavigationStarted(url);
            }
            @Override public void onPageCommitVisible(WebView sender,String url) {
                if (sender==view) framed.onTopNavigationCommitted(url);
            }
            @Override public boolean shouldOverrideUrlLoading(WebView sender,WebResourceRequest request) {
                // Normal links go through the deliberately narrow native
                // action; this WebView is never an arbitrary browser.
                if (!request.isForMainFrame()) return false;
                framed.onTopNavigationFailedOrDetached();
                return true;
            }
            @Override public WebResourceResponse shouldInterceptRequest(WebView sender,WebResourceRequest request) {
                return assets.serve(request.getMethod(),request.getUrl());
            }
            @Override public void onReceivedError(WebView sender,WebResourceRequest request,WebResourceError error) {
                if (request.isForMainFrame()) framed.onTopNavigationFailedOrDetached();
            }
        });
    }

    public void open() {
        if (loaded) throw new IllegalStateException("Android original document already loaded");
        loaded=true;
        framed.prepareTopDocument();
        view.loadUrl("https://localhost/index.html");
    }

    public void resume() { runtime.resume(); }

    @Override public void close() {
        framed.close();
        runtime.bindFrameTransport(null);
        view.stopLoading();
    }
}

