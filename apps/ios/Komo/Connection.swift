import Combine
import UIKit

/// 从打开 App 到看见网页的整个过程：联网、登录、找到电脑、开代理。
@MainActor
final class Connection: ObservableObject {
    enum Phase: Equatable {
        case connecting
        /// 地址要等 Tailscale 给，刚开始是空的。
        case signedOut(URL?)
        case needsApproval
        case searching
        /// 空的就是没找到。
        case choosing([Tailnet.Computer])
        case browsing(URL, Tailnet.Proxy)
        case failed(String)
    }

    @Published private(set) var phase = Phase.connecting

    private var work: Task<Void, Never>?
    private static let savedKey = "komo.url"

    private var saved: URL? {
        get { UserDefaults.standard.url(forKey: Self.savedKey) }
        set { UserDefaults.standard.set(newValue, forKey: Self.savedKey) }
    }

    func start(choosing: Bool = false) {
        run { connection in
            connection.phase = .connecting
            try await Tailnet.start(Self.config())
            try await connection.waitUntilReady()
            if let url = connection.saved, !choosing {
                try await connection.browse(url)
            } else {
                try await connection.search(openOnlyOne: !choosing)
            }
        }
    }

    /// 换一台电脑：只找到一台也停下来让人看，不自动打开。
    func choose() { start(choosing: true) }

    func open(_ computer: Tailnet.Computer) {
        run { connection in
            try await connection.browse(computer.url)
            connection.saved = computer.url
        }
    }

    func signOut() {
        run { connection in
            connection.phase = .connecting
            connection.saved = nil
            try await Tailnet.logout()
            connection.start()
        }
    }

    /// 网页打不开。登录可能到期了，也可能只是电脑睡了。
    func pageFailed(_ message: String) {
        guard case .browsing = phase else { return }
        run { connection in
            if try await connection.waitUntilReady() {
                connection.start()
            } else {
                connection.phase = .failed(message)
            }
        }
    }

    /// 回到前台：iOS 可能已经收走了后台 App 的套接字，重开代理。端口没变的话 `phase` 不变，网页原地接着用。
    func resume() {
        guard case let .browsing(url, _) = phase else { return }
        run { connection in
            try? await Tailnet.resume()
            try await connection.browse(url)
        }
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

    private func search(openOnlyOne: Bool) async throws {
        phase = .searching
        // 刚联网时别的设备可能还没显示在线；电脑刚打开开关时证书也要等一会儿。
        for attempt in 0..<4 {
            if attempt > 0 { try await Task.sleep(for: .seconds(2)) }
            let found = try await Tailnet.find()
            try Task.checkCancellation()
            if found.count == 1, openOnlyOne {
                try await browse(found[0].url)
                saved = found[0].url
                return
            }
            if !found.isEmpty {
                phase = .choosing(found)
                return
            }
        }
        phase = .choosing([])
    }

    /// 返回中途有没有停下来让人处理（登录、批准）。
    @discardableResult
    private func waitUntilReady() async throws -> Bool {
        var asked = false
        var waited = 0
        while true {
            let status = try await Tailnet.status()
            try Task.checkCancellation()
            switch status.state {
            case .ready:
                return asked
            case .starting:
                break
            case .needsApproval:
                asked = true
                if phase != .needsApproval { phase = .needsApproval }
            case .signedOut:
                asked = true
                let url = status.auth_url.flatMap(URL.init(string:))
                if phase != .signedOut(url) { phase = .signedOut(url) }
                Self.reportForTesting(url)
                // 第一次启动会自己要登录地址；登录到期的要我们开口。
                if url == nil {
                    waited += 1
                    if waited % 10 == 5 { try await Tailnet.login() }
                }
            }
            try await Task.sleep(for: .milliseconds(500))
        }
    }

    private static func config() throws -> Tailnet.Config {
        var dir = URL.applicationSupportDirectory.appending(path: "tailnet", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        // 里面是这台设备的私钥：不进备份，免得恢复到另一台手机上变成两台共用一个身份。
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try dir.setResourceValues(values)
        var config = Tailnet.Config(dir: dir.path(percentEncoded: false), hostname: UIDevice.current.userInterfaceIdiom == .pad ? "komo-ipad" : "komo-iphone")
        #if DEBUG
        config.control_url = ProcessInfo.processInfo.environment["KOMO_CONTROL_URL"]
        #endif
        return config
    }

    /// 流水线里没有人点登录，把登录地址写到指定的文件，由那边的模拟网络放行（scripts/simulator-check.sh）。
    private static func reportForTesting(_ url: URL?) {
        #if DEBUG
        guard let path = ProcessInfo.processInfo.environment["KOMO_AUTH_FILE"], let url else { return }
        try? url.absoluteString.write(toFile: path, atomically: true, encoding: .utf8)
        #endif
    }
}
