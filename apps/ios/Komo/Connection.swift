import Combine
import Network
import UIKit

/// 从打开 App 到看见网页的整个过程：知道 Komo 的地址，就打开它的网页，在里面用账号登录。
@MainActor
final class Connection: ObservableObject {
    enum Phase: Equatable {
        /// 填 Komo 的地址，只有没预先写入地址的包才有。文字是上一次没成的原因。
        case welcome(String?)
        case connecting
        case browsing(URL, Tailnet.Proxy)
        case failed(String)
    }

    @Published private(set) var phase = Phase.connecting

    private var work: Task<Void, Never>?
    private let network = NWPathMonitor()
    private var interface: String?
    private var online = false
    private static let addressKey = "komo.account"
    private static let pageKey = "komo.page"

    /// 预先写进安装包的地址（`apps/address.xcconfig`），没写就是空的。
    static let preset = (Bundle.main.object(forInfoDictionaryKey: "KomoAddress") as? String).flatMap(address)

    /// Komo 的地址。只存和预先写入的不一样的：人填的，或者 Komo 说自己换到了的。
    private(set) var address: URL? {
        get { UserDefaults.standard.string(forKey: Self.addressKey).flatMap(URL.init(string:)) ?? Self.preset }
        set {
            guard newValue != address else { return }
            UserDefaults.standard.set(newValue == Self.preset ? nil : newValue?.absoluteString, forKey: Self.addressKey)
            UserDefaults.standard.removeObject(forKey: Self.pageKey)
        }
    }

    init() {
        network.pathUpdateHandler = { [weak self] path in
            let name = path.status == .satisfied ? path.availableInterfaces.first?.name : nil
            Task { @MainActor in self?.networkChanged(to: name) }
        }
        network.start(queue: .global(qos: .utility))
        // 以前内置 Tailscale 时存的设备私钥。
        try? FileManager.default.removeItem(at: .applicationSupportDirectory.appending(path: "tailnet"))
    }

    /// 上次存下的首页。有它就先开网页，连上网之前的请求在代理那边等着。
    var page: String? { UserDefaults.standard.string(forKey: Self.pageKey) }

    func start() {
        guard let url = address else { return welcome() }
        run { connection in
            if case .browsing = connection.phase {} else { connection.phase = .connecting }
            try await connection.browse(url)
            if let html = try? await Tailnet.page() {
                try Task.checkCancellation()
                UserDefaults.standard.set(html, forKey: Self.pageKey)
            }
            // 先画的是存下的首页，网页自己不会报打不开。
            if try await connection.returnToPreset(from: url) { return }
            // 正开着的不打断，下次打开或回到前台时换过去。
            if let next = try? await Tailnet.newAddress(), !Task.isCancelled { connection.address = next }
        }
    }

    /// 填地址的那一页。
    func welcome() {
        work?.cancel()
        phase = .welcome(nil)
    }

    /// 填好了地址。确认那头真是 Komo 才记下来。
    func connect(to text: String) {
        run { connection in
            guard let url = Self.address(text) else {
                connection.phase = .welcome(String(localized: "地址不对，要像 https://komo.example.com 这样。"))
                return
            }
            connection.phase = .connecting
            guard try await Tailnet.isKomo(url) else {
                connection.phase = .welcome(String(localized: "这个地址上没有找到 Komo。检查一下地址，或者稍后再试。"))
                return
            }
            try Task.checkCancellation()
            connection.address = url
            connection.start()
        }
    }

    func pageFailed(_ message: String) {
        guard case let .browsing(url, _) = phase else { return }
        run { connection in
            if try await !connection.returnToPreset(from: url) { connection.phase = .failed(message) }
        }
    }

    /// 回到前台：iOS 可能已经收走了后台 App 的套接字，重开代理。端口没变的话 `phase` 不变，网页原地接着用。
    func resume() {
        if case .browsing = phase { start() }
    }

    /// 退到后台：收起直连。回来时网页交 cookie 就会重连。
    func pause() {
        Task { try? await Tailnet.pause() }
    }

    /// Komo 给过的地址不能用了，回到预先写入的那个。返回是不是回去了。
    private func returnToPreset(from url: URL) async throws -> Bool {
        guard let preset = Self.preset, url != preset, try await !Tailnet.isKomo(url), try await Tailnet.isKomo(preset) else { return false }
        try Task.checkCancellation()
        address = preset
        start()
        return true
    }

    /// 没写协议的补上 https。登录要用 cookie，不接受没加密的地址。
    private static func address(_ text: String) -> URL? {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let parts = URLComponents(string: text.contains("://") ? text : "https://\(text)"),
              parts.scheme?.lowercased() == "https", let host = parts.host, !host.isEmpty else { return nil }
        var url = URLComponents()
        url.scheme = "https"
        url.host = host.lowercased()
        url.port = parts.port
        url.path = "/"
        return url.url
    }

    /// 旧的直连走的是旧网络，要重新来。
    private func networkChanged(to name: String?) {
        guard name != interface else { return }
        interface = name
        guard name != nil else { return }
        if online { Task { try? await Tailnet.networkMoved() } }
        online = true
    }

    private func run(_ body: @escaping @MainActor (Connection) async throws -> Void) {
        work?.cancel()
        work = Task { [weak self] in
            guard let self else { return }
            do {
                try await body(self)
            } catch is CancellationError {
            } catch {
                if !Task.isCancelled { phase = .failed(error.localizedDescription) }
            }
        }
    }

    private func browse(_ url: URL) async throws {
        let next = Phase.browsing(url, try await Tailnet.proxy(to: url))
        try Task.checkCancellation()
        if phase != next { phase = next }
    }
}
