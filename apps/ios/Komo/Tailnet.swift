import Foundation
import KomoTailnet

/// 联网那部分（`tailnet/`）的 Swift 一侧。每个调用都可能等网络，所以都放到自己的队列上跑。
enum Tailnet {
    struct Proxy: Decodable, Equatable {
        var host: String
        var port: UInt16
        var username: String
        var password: String
    }

    struct Failure: LocalizedError {
        var errorDescription: String?
    }

    private struct Account: Encodable { var url: URL }

    /// 去这个地址的本机代理。反复调没关系，App 回到前台时要调一次。
    static func proxy(to url: URL) async throws -> Proxy {
        try await call(with: try JSONEncoder().encode(Account(url: url)), KomoAccountProxy)
    }

    static func isKomo(_ url: URL) async throws -> Bool {
        try await call(with: try JSONEncoder().encode(Account(url: url)), KomoAccountCheck)
    }

    static func page() async throws -> String { try await call { KomoAccountPage() } }
    /// Komo 换到的公开地址，没换就是空的。
    static func newAddress() async throws -> URL? {
        let address: String = try await call { KomoAccountNewAddress() }
        return URL(string: address)
    }
    static func pause() async throws { let _: Bool = try await call { KomoAccountPause() } }
    static func networkMoved() async throws { let _: Bool = try await call { KomoAccountNetworkMoved() } }

    /// 交出网页的登录 cookie，底下拿它去连直连；空的是没登录。
    static func signedIn(_ cookie: String) async throws {
        let _: Bool = try await call(with: Data(cookie.utf8), KomoAccountSignedIn)
    }

    private static func call<Value: Decodable>(with data: Data, _ body: @escaping (UnsafeMutablePointer<CChar>) -> UnsafeMutablePointer<CChar>?) async throws -> Value {
        let text = String(decoding: data, as: UTF8.self)
        return try await call { text.withCString { body(UnsafeMutablePointer(mutating: $0)) } }
    }

    private struct Reply<Value: Decodable>: Decodable {
        var ok: Value?
        var error: String?
    }

    private static let queue = DispatchQueue(label: "dev.komo.tailnet", attributes: .concurrent)

    private static func call<Value: Decodable>(_ body: @escaping () -> UnsafeMutablePointer<CChar>?) async throws -> Value {
        try await withCheckedThrowingContinuation { continuation in
            queue.async {
                guard let text = body() else { return continuation.resume(throwing: Failure()) }
                let data = Data(String(cString: text).utf8)
                KomoTailnetFree(text)
                continuation.resume(with: Result {
                    let reply = try JSONDecoder().decode(Reply<Value>.self, from: data)
                    guard let value = reply.ok else { throw Failure(errorDescription: reply.error) }
                    return value
                })
            }
        }
    }
}
