import Combine
import SwiftUI
import UIKit

/// 网页开着就是网页，其余时候是连接页。用 UIKit 是因为状态栏文字的颜色要跟着网页的底色变。
final class RootController: UIViewController {
    private let connection: Connection
    private var watching: AnyCancellable?
    private var current: UIViewController?

    init(connection: Connection) {
        self.connection = connection
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .komoSurface
        watching = connection.$phase.sink { [weak self] phase in self?.show(phase) }
    }

    override var childForStatusBarStyle: UIViewController? { current as? WebController }
    override var preferredStatusBarStyle: UIStatusBarStyle { .lightContent }

    private func show(_ phase: Connection.Phase) {
        if case let .browsing(url, proxy) = phase {
            let web = WebController(url: url, proxy: proxy, page: connection.page)
            web.onFailure = { [weak connection] in connection?.pageFailed($0) }
            replace(with: web)
        } else if !(current is UIHostingController<ConnectView>) {
            replace(with: UIHostingController(rootView: ConnectView(connection: connection)))
        }
    }

    private func replace(with next: UIViewController) {
        presentedViewController?.dismiss(animated: true)
        current?.willMove(toParent: nil)
        current?.view.removeFromSuperview()
        current?.removeFromParent()
        addChild(next)
        next.view.frame = view.bounds
        next.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(next.view)
        next.didMove(toParent: self)
        current = next
        setNeedsStatusBarAppearanceUpdate()
    }
}

extension UIColor {
    /// 与 `apps/client/src/styles.css` 深色的 `--color-surface`、`--color-text`、`--color-muted` 同值。
    static let komoSurface = UIColor(red: 0x13 / 255, green: 0x13 / 255, blue: 0x14 / 255, alpha: 1)
    static let komoText = UIColor(red: 0xF4 / 255, green: 0xF3 / 255, blue: 0xF0 / 255, alpha: 1)
    static let komoMuted = UIColor(red: 0xA8 / 255, green: 0xA8 / 255, blue: 0xAD / 255, alpha: 1)
}
