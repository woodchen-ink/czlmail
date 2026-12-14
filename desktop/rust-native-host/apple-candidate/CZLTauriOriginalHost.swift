#if os(macOS)
import Foundation
import WebKit

@available(macOS 11.0, *)
@MainActor
private final class CZLTauriOriginalHost: NSObject, WKNavigationDelegate {
    private static var windows: [UInt: CZLTauriOriginalHost] = [:]
    private let view: WKWebView
    private weak var previous: WKNavigationDelegate?
    private let frames: CZLOriginalWKFrame

    init(view: WKWebView, digest: Data) throws {
        self.view = view
        previous = view.navigationDelegate
        frames = try CZLOriginalWKFrame(view: view, owner: CZLAppleNativeBinding(),
            separatelyVerifiedAssetDigest: digest)
        super.init()
        // Tauri still owns the exact same NSWindow and WKWebView. This
        // adapter owns only original-document admission and forwards the
        // previous delegate's compatible lifecycle.
        view.navigationDelegate = self
    }

    static func open(pointer: UnsafeMutableRawPointer, digest: Data) throws {
        let identity = UInt(bitPattern: pointer)
        guard windows[identity] == nil else { throw CZLOriginalWKFrame.Fault.retired }
        let view = Unmanaged<WKWebView>.fromOpaque(pointer).takeUnretainedValue()
        let host = try CZLTauriOriginalHost(view: view,digest: digest)
        do {
            try host.frames.loadOriginal()
            windows[identity] = host
        } catch {
            host.stop()
            throw error
        }
    }

    static func close(pointer: UnsafeMutableRawPointer) {
        let identity = UInt(bitPattern: pointer)
        windows.removeValue(forKey: identity)?.stop()
    }

    private func stop() {
        frames.close()
        if (view.navigationDelegate as AnyObject?) === self {
            view.navigationDelegate = previous
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard webView === view, frames.permits(action) else { decisionHandler(.cancel); return }
        if let previous, previous.responds(to:NSSelectorFromString("webView:decidePolicyForNavigationAction:decisionHandler:")) {
            previous.webView?(webView,decidePolicyFor:action,decisionHandler:decisionHandler)
        } else {
            decisionHandler(.allow)
        }
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        frames.committed(webView, navigation)
        previous?.webView?(webView,didCommit:navigation)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        frames.navigationFailedOrRedirected()
        previous?.webView?(webView,didFail:navigation,withError:error)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        frames.navigationFailedOrRedirected()
        previous?.webView?(webView,didFailProvisionalNavigation:navigation,withError:error)
    }

    func webView(_ webView: WKWebView, didReceiveServerRedirectForProvisionalNavigation navigation: WKNavigation!) {
        frames.navigationFailedOrRedirected()
        previous?.webView?(webView,didReceiveServerRedirectForProvisionalNavigation:navigation)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        frames.navigationFailedOrRedirected()
        previous?.webViewWebContentProcessDidTerminate?(webView)
    }
}

@available(macOS 11.0, *)
@_cdecl("CzlAppleInstallTauriWK")
public func czlAppleInstallTauriWK(_ pointer: UnsafeMutableRawPointer?,
                                  _ sha: UnsafePointer<UInt8>?, _ len: Int) -> Int32 {
    guard Thread.isMainThread, let pointer, let sha, len == 32 else { return 0 }
    let digest = Data(bytes: sha,count: len)
    return MainActor.assumeIsolated {
        do { try CZLTauriOriginalHost.open(pointer: pointer,digest:digest);return 1 }
        catch { return 0 }
    }
}

@available(macOS 11.0, *)
@_cdecl("CzlAppleRetireTauriWK")
public func czlAppleRetireTauriWK(_ pointer: UnsafeMutableRawPointer?) {
    guard Thread.isMainThread, let pointer else { return }
    MainActor.assumeIsolated { CZLTauriOriginalHost.close(pointer:pointer) }
}
#endif

