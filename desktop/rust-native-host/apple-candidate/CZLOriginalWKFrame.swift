import Foundation
import WebKit
#if os(macOS)
import AppKit
#elseif os(iOS)
import UIKit
#endif

@available(macOS 11.0, iOS 14.0, *)
public protocol CZLAppleRustWindow: Sendable {
        /// Obtains a new one-document grant from the native Rust owner; no
        /// renderer payload participates in preparing this script.
        func prepare(_ epoch: UInt64, _ assetDigest: Data) throws -> CZLOriginalWKFrame.Document
        func revoke(_ epoch: UInt64)
        /// Calls the Rust document and worker gates after an independently
        /// verified WKScriptMessage. Bytes remain JSON, not eval text.
        func call(_ epoch: UInt64, _ digest: Data, _ frameURL: String, _ nonce: String,
                  _ method: String, _ jsonArgs: Data) throws -> Data
    }


/// Native WKWebView sender boundary for the future original macOS Tauri
/// window and the iOS shell. Used only with a separately baked export.
/// A platform window owner calls these lifecycle functions; the existing
/// released app does not install this class or its handler.
@available(macOS 11.0, iOS 14.0, *)
@MainActor
public final class CZLOriginalWKFrame: NSObject, WKScriptMessageHandlerWithReply {
    public struct Document: Sendable {
        public let epoch: UInt64
        public let script: String
        public let expectedAssetDigest: Data
        public init(epoch: UInt64, script: String, expectedAssetDigest: Data) {
            self.epoch = epoch
            self.script = script
            self.expectedAssetDigest = expectedAssetDigest
        }
    }

    public enum Fault: Error {
        case asset, retired, wrongFrame, malformed, unavailable
    }

    private final class Lifetime: @unchecked Sendable {
        private let lock = NSLock()
        private var valid = true
        var live: Bool {
            lock.lock(); defer { lock.unlock() }
            return valid
        }
        func retire() {
            lock.lock(); valid = false; lock.unlock()
        }
    }

    private struct Active {
        let document: Document
        let lifetime: Lifetime
        var expectedNavigation: WKNavigation?
        var committed: Bool
    }

    private static let handler = "czlOriginalApple"
    private static let originScheme = "czl-original"
    private static let originHost = "app"
    private weak var view: WKWebView?
    private let rust: CZLAppleRustWindow
    private let auditedDigest: Data
    private let queue = DispatchQueue(label: "net.czl.mail.original-webview",attributes: .concurrent)
    private var current: Active?
    private static var nextEpoch: UInt64 = 0
    private var closed = false
    private var inflight = 0

    public init(view: WKWebView, owner: CZLAppleRustWindow, separatelyVerifiedAssetDigest: Data) throws {
        guard separatelyVerifiedAssetDigest.count == 32,
              separatelyVerifiedAssetDigest.contains(where: { $0 != 0 }) else { throw Fault.asset }
        self.view = view
        rust = owner
        auditedDigest = separatelyVerifiedAssetDigest
        super.init()
        // The old renderer never receives any generic handler name for
        // owned profiles, account secrets or local file-system access.
        view.configuration.userContentController.addScriptMessageHandler(
            self, contentWorld: .page, name: Self.handler)
    }

    /// Candidate native owner invokes before initial navigation. The
    /// controller is dedicated to the immutable original export.
    public func loadOriginal() throws {
        retireCurrent()
        guard !closed, let view, Self.nextEpoch < UInt64.max,
              let url = URL(string: "czl-original://app/index.html") else { throw Fault.retired }
        Self.nextEpoch += 1
        let epoch = Self.nextEpoch
        let prepared = try rust.prepare(epoch, auditedDigest)
        guard prepared.epoch == epoch, prepared.expectedAssetDigest == auditedDigest,
              !prepared.script.isEmpty, prepared.script.utf8.count <= 64 * 1024 else {
            rust.revoke(epoch); throw Fault.asset
        }
        let content = view.configuration.userContentController
        content.removeAllUserScripts()
        content.addUserScript(WKUserScript(source: prepared.script,
            injectionTime: .atDocumentStart, forMainFrameOnly: true, in: .page))
        current = Active(document: prepared, lifetime: Lifetime(), expectedNavigation: nil, committed: false)
        guard let navigation = view.load(URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData)) else {
            retireCurrent(); throw Fault.unavailable
        }
        current?.expectedNavigation = navigation
    }

    /// Forwarded from the native WebView navigation delegate, not a page
    /// event. Returning false must prevent the top navigation.
    public func permits(_ action: WKNavigationAction) -> Bool {
        guard let target = action.targetFrame else { return false }
        guard target.isMainFrame else {
            // Content-only subframes can load the original same origin or
            // the old inert sentinel, but never receive any native authority.
            return Self.exactOrigin(action.request.url) || action.request.url?.absoluteString == "about:blank"
        }
        guard let active = current, !active.committed, Self.exactEntry(action.request.url) else {
            retireCurrent()
            return false
        }
        return true
    }

    public func committed(_ sender: WKWebView, _ navigation: WKNavigation?) {
        guard sender === view, let navigation, let active = current,
              navigation === active.expectedNavigation, Self.exactEntry(sender.url),
              active.lifetime.live else { retireCurrent(); return }
        current?.committed = true
    }

    public func navigationFailedOrRedirected() {
        retireCurrent()
    }

    // Declared by WKScriptMessageHandlerWithReply. The framework supplies
    // sender frame, its origin, request and the exact WebView identity.
    public func userContentController(_ controller: WKUserContentController,
                                      didReceive message: WKScriptMessage,
                                      replyHandler: @escaping (Any?, String?) -> Void) {
        guard !closed, let view, message.webView === view,
              controller === view.configuration.userContentController,
              message.name == Self.handler, message.frameInfo.isMainFrame,
              Self.nativeOrigin(message.frameInfo.securityOrigin),
              Self.exactEntry(message.frameInfo.request.url),
              Self.exactOrigin(view.url), let active = current,
              active.lifetime.live else {
            replyHandler(nil, "native document refused")
            return
        }
        guard active.committed else {
            replyHandler(["czlLoading": true], nil)
            return
        }
        guard inflight < 32, let value = message.body as? [String: Any], value.count == 3,
              let token = value["nonce"] as? String, token.utf8.count == 43,
              let method = value["method"] as? String, method.utf8.count <= 80,
              let text = value["args"] as? String,
              text.utf8.count <= (method == "AddNoteAttachment" ? 36 << 20 : 4 << 20) else {
            replyHandler(nil, "invalid native arguments")
            return
        }
        if method == "BrowserOpenURL" {
            // The verified original link action can open HTTP(S), never
            // an arbitrary native URL scheme or a local file.
            guard let args = try? JSONDecoder().decode([String].self,from:Data(text.utf8)),
                  args.count == 1, args[0].utf8.count <= 8192,
                  let target = URLComponents(string:args[0]), let scheme = target.scheme?.lowercased(),
                  (scheme == "http" || scheme == "https"), target.host != nil,
                  target.user == nil, target.password == nil, let url=target.url else {
                replyHandler(nil,"unsupported external URL");return
            }
            #if os(macOS)
            if NSWorkspace.shared.open(url) && active.lifetime.live { replyHandler("null",nil) }
            else { replyHandler(nil,"native browser launch unavailable") }
            #elseif os(iOS)
            UIApplication.shared.open(url,options:[:]) { didOpen in
                if didOpen { replyHandler("null",nil) }
                else { replyHandler(nil,"native browser launch unavailable") }
            }
            #else
            replyHandler(nil,"native browser launch unavailable")
            #endif
            return
        }
        let args = Data(text.utf8)
        let owner = rust
        let frameURL = message.frameInfo.request.url?.absoluteString ?? ""
        let document = active.document
        let lifetime = active.lifetime
        // WebKit's reply closure is returned only on the main actor.
        let answer = Reply(replyHandler)
        inflight += 1
        queue.async { [weak self] in
            var result: Result<Data, Error>
            if !lifetime.live {
                result = .failure(Fault.retired)
            } else {
                result = Result {
                    try owner.call(document.epoch, document.expectedAssetDigest, frameURL, token, method, args)
                }
            }
            let done = result
            DispatchQueue.main.async {
                self?.inflight -= 1
                guard let self, lifetime.live, self.current?.document.epoch == document.epoch,
                      self.current?.committed == true, Self.exactOrigin(self.view?.url) else {
                    answer.finish(nil, "native document retired; do not repeat a write")
                    return
                }
                switch done {
                case .success(let bytes):
                    guard bytes.count <= 36 << 20, let json = String(data: bytes, encoding: .utf8) else {
                        answer.finish(nil, "invalid native result")
                        return
                    }
                    answer.finish(json, nil)
                case .failure(let error):
                    if let fault = error as? CZLAppleNativeBinding.Fault, case let .native(message) = fault {
                        answer.finish(nil,message)
                    } else { answer.finish(nil,"native method did not complete") }
                }
            }
        }
    }

    /// The current UI is detached before this owner releases its Rust worker.
    public func close() {
        guard !closed else { return }
        retireCurrent()
        closed = true
        view?.configuration.userContentController.removeScriptMessageHandler(
            forName: Self.handler, contentWorld: .page)
    }

    private func retireCurrent() {
        if let current {
            current.lifetime.retire()
            rust.revoke(current.document.epoch)
            self.current = nil
        }
        view?.configuration.userContentController.removeAllUserScripts()
    }

    private static func nativeOrigin(_ origin: WKSecurityOrigin) -> Bool {
        origin.protocol == originScheme && origin.host == originHost && origin.port == 0
    }
    private static func exactOrigin(_ url: URL?) -> Bool {
        guard let url else { return false }
        return url.scheme == originScheme && url.host == originHost && url.user == nil &&
            url.password == nil && url.port == nil
    }
    private static func exactEntry(_ url: URL?) -> Bool {
        guard let url, exactOrigin(url), url.query == nil, url.fragment == nil else { return false }
        return url.path == "/" || url.path == "/index.html"
    }

    private final class Reply: @unchecked Sendable {
        let callback: (Any?, String?) -> Void
        init(_ callback: @escaping (Any?, String?) -> Void) { self.callback = callback }
        @MainActor func finish(_ payload: Any?, _ error: String?) { callback(payload, error) }
    }
}

