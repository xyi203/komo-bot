import Foundation
import KomoTailnet

/// 内置 Tailscale 的 Swift 一侧。每个调用都可能等网络，所以都放到自己的队列上跑。实现在 `tailnet/`。
enum Tailnet {
    struct Config: Encodable {
        var dir: String
        var hostname: String
        var control_url: String?
    }

    struct Status: Decodable {
        enum State: String, Decodable {
            case starting, ready
            case signedOut = "signed_out"
            case needsApproval = "needs_approval"
        }
        var state: State
        var auth_url: String?
    }

    struct Computer: Decodable, Hashable {
        var name: String
        var url: URL
    }

    struct Proxy: Decodable, Equatable {
        var host: String
        var port: UInt16
        var username: String
        var password: String
    }

    struct Failure: LocalizedError {
        var errorDescription: String?
    }

    static func start(_ config: Config) async throws {
        let json = String(decoding: try JSONEncoder().encode(config), as: UTF8.self)
        let _: Bool = try await call { json.withCString { KomoTailnetStart(UnsafeMutablePointer(mutating: $0)) } }
    }

    static func status() async throws -> Status { try await call { KomoTailnetStatus() } }
    static func login() async throws { let _: Bool = try await call { KomoTailnetLogin() } }
    static func logout() async throws { let _: Bool = try await call { KomoTailnetLogout() } }
    static func find() async throws -> [Computer] { try await call { KomoTailnetFind() } }
    static func resume() async throws { let _: Bool = try await call { KomoTailnetResume() } }

    static func proxy(to url: URL) async throws -> Proxy {
        try await call { url.absoluteString.withCString { KomoTailnetProxy(UnsafeMutablePointer(mutating: $0)) } }
    }

    /// Komo 的首页 HTML。
    static func page(of url: URL) async throws -> String {
        try await call { url.absoluteString.withCString { KomoTailnetPage(UnsafeMutablePointer(mutating: $0)) } }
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
