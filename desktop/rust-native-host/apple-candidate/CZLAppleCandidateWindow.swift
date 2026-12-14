import Foundation
import WebKit

// iOS candidate view container. A separately signed shell presents this
// view only after CZLAppleNativeBinding.startOriginal succeeds off the UI
// thread. It never replaces the released iOS/Go shell in this repository.
@available(macOS 11.0, iOS 14.0, *)
@MainActor
public final class CZLAppleCandidateWindow: NSObject, WKNavigationDelegate {
    public let view: WKWebView
    private let frames: CZLOriginalWKFrame

    /// For the iOS candidate. The desktop adapter instead connects
    /// CZLOriginalWKFrame to the Tauri-owned WKWebView and forwards the
    /// native lifecycle, so the desktop window remains a Tauri window.
    public init(binding:CZLAppleNativeBinding,exportDigest:Data) throws {
        let config=WKWebViewConfiguration()
        config.websiteDataStore = .default()
        config.setURLSchemeHandler(CZLAppleAssets(),forURLScheme:"czl-original")
        view=WKWebView(frame:.zero,configuration:config)
        frames=try CZLOriginalWKFrame(view:view,owner:binding,separatelyVerifiedAssetDigest:exportDigest)
        super.init()
        view.navigationDelegate=self
    }

    public func start() throws { try frames.loadOriginal() }

    public func webView(_ view: WKWebView, decidePolicyFor action: WKNavigationAction,
                        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard view === self.view else { decisionHandler(.cancel); return }
        decisionHandler(frames.permits(action) ? .allow : .cancel)
    }

    public func webView(_ view: WKWebView, didCommit navigation: WKNavigation!) {
        guard view === self.view else{return}
        frames.committed(view,navigation)
    }

    public func webView(_ view: WKWebView, didReceiveServerRedirectForProvisionalNavigation navigation: WKNavigation!) {
        if view === self.view{frames.navigationFailedOrRedirected()}
    }

    public func webView(_ view: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if view === self.view{frames.navigationFailedOrRedirected()}
    }

    public func webView(_ view: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        if view === self.view{frames.navigationFailedOrRedirected()}
    }

    public func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        if webView === self.view{frames.navigationFailedOrRedirected()}
    }

    public func close() {
        frames.close()
        view.navigationDelegate=nil
        view.stopLoading()
    }
}

