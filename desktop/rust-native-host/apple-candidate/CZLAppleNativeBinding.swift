import Foundation
import WebKit
import CZLRustAppleBridge

@available(macOS 11.0, iOS 14.0, *)
public struct CZLAppleNativeBinding: CZLAppleRustWindow, Sendable {
    public struct ApprovedProvider: Encodable, Sendable {
        public let origin: String
        public let addresses: [String]
        public init(_ origin: String, addresses: [String]) {
            self.origin = origin
            self.addresses = addresses
        }
    }
    private struct Startup: Encodable {
        let bundle: String
        let profile: String
        let window: UInt64
        let candidateOnly: Bool
        let assetDigest: String
        let timezone: String
        let providers: [ApprovedProvider]
    }

    public enum Fault: Error { case refused, malformed, native(String) }

    /// Only the native candidate launch coordinator calls this off the UI
    /// queue. The root, account origins and signer/audit were not chosen
    /// by WebKit or a renderer command.
    public static func startOriginal(
        exactProfile: URL, nativeWindowID: UInt64, reviewedExport: Data,
        providers: [ApprovedProvider]
    ) throws -> CZLAppleNativeBinding {
        guard reviewedExport.count == 32, nativeWindowID > 0, exactProfile.isFileURL,
              let app = Bundle.main.bundleIdentifier, app == "net.czl.mail",
              !providers.isEmpty, providers.count <= 16 else { throw Fault.refused }
        let startup = Startup(bundle: app, profile: exactProfile.path, window: nativeWindowID,
            candidateOnly: true, assetDigest: reviewedExport.map { String(format:"%02x",$0) }.joined(),
            timezone: TimeZone.current.identifier, providers: providers)
        let payload = try JSONEncoder().encode(startup)
        let result = payload.withUnsafeBytes { buffer in
            CzlAppleStart(buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count)
        }
        guard result == 1 else { throw Fault.refused }
        return CZLAppleNativeBinding()
    }
    private static func take(_ result: CZLAppleBlob) throws -> Data {
        defer { if let pointer = result.data { CzlAppleFree(pointer) } }
        let length = result.len
        guard length >= 0, length <= 384 << 20, length == 0 || result.data != nil else { throw Fault.malformed }
        let bytes = result.data.map { Data(bytes: $0, count: length) } ?? Data()
        guard result.err == 0 else {
            throw Fault.native(String(data: bytes,encoding:.utf8) ?? "native operation refused")
        }
        return bytes
    }
    public func prepare(_ epoch: UInt64,_ assetDigest: Data) throws -> CZLOriginalWKFrame.Document {
        let out = assetDigest.withUnsafeBytes {
            CzlApplePrepare(epoch,$0.bindMemory(to:UInt8.self).baseAddress,$0.count)
        }
        guard let script = String(data:try Self.take(out),encoding:.utf8) else { throw Fault.malformed }
        return CZLOriginalWKFrame.Document(epoch:epoch,script:script,expectedAssetDigest:assetDigest)
    }
    public func revoke(_ epoch: UInt64) { CzlAppleRevoke(epoch) }
    public func call(_ epoch: UInt64,_ digest: Data,_ frameURL: String,_ nonce: String,
                     _ method: String,_ jsonArgs: Data) throws -> Data {
        let path=Data(frameURL.utf8),token=Data(nonce.utf8),tag=Data(method.utf8)
        let output = digest.withUnsafeBytes { pin in path.withUnsafeBytes { url in token.withUnsafeBytes { key in
            tag.withUnsafeBytes { cmd in jsonArgs.withUnsafeBytes { args in
                CzlAppleCall(epoch,pin.bindMemory(to:UInt8.self).baseAddress,pin.count,
                    url.bindMemory(to:UInt8.self).baseAddress,url.count,
                    key.bindMemory(to:UInt8.self).baseAddress,key.count,
                    cmd.bindMemory(to:UInt8.self).baseAddress,cmd.count,
                    args.bindMemory(to:UInt8.self).baseAddress,args.count)
            }}
        }}}
        return try Self.take(output)
    }

    public static func asset(_ url: URL) throws -> (Data,String,String) {
        let input=Data(url.absoluteString.utf8)
        let received=input.withUnsafeBytes {
            CzlAppleAsset($0.bindMemory(to:UInt8.self).baseAddress,$0.count)
        }
        // Free each ownership exactly once even if one sibling is invalid.
        let body=Result{try take(received.contents)}
        let mime=Result{try take(received.mime)}
        let csp=Result{try take(received.csp)}
        guard let media=String(data:try mime.get(),encoding:.utf8),
              let policy=String(data:try csp.get(),encoding:.utf8), !media.isEmpty,!policy.isEmpty
        else { throw Fault.malformed }
        return (try body.get(),media,policy)
    }
}

@available(macOS 11.0, iOS 14.0, *)
@MainActor
public final class CZLAppleAssets: NSObject, WKURLSchemeHandler {
    public func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        guard task.request.httpMethod == "GET", let url=task.request.url else { deny(task); return }
        do {
            let (payload,mime,csp) = try CZLAppleNativeBinding.asset(url)
            guard let out = HTTPURLResponse(url:url,statusCode:200,httpVersion:"HTTP/1.1",
                headerFields:["Content-Type":mime,"Content-Security-Policy":csp,
                              "X-Content-Type-Options":"nosniff","Referrer-Policy":"no-referrer"]) else{
                deny(task);return
            }
            task.didReceive(out)
            task.didReceive(payload)
            task.didFinish()
        } catch { deny(task) }
    }

    public func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {
        // The immutable response is delivered synchronously on the UI actor;
        // no background task or path permission survives a stop.
    }
    private func deny(_ task: WKURLSchemeTask) {
        task.didFailWithError(URLError(.resourceUnavailable))
    }
}

