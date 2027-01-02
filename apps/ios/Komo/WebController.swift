import AuthenticationServices
import CryptoKit
import Network
import UIKit
import WebKit

/// 占满屏幕的 Komo 网页。只有去 Komo 的流量走内置代理，网页里别的地址照常直连。
final class WebController: UIViewController, WKNavigationDelegate, WKUIDelegate, WKHTTPCookieStoreObserver, ASWebAuthenticationPresentationContextProviding {
    var onFailure: ((String) -> Void)?

    private let url: URL
    private let web: WKWebView
    private let page: String?
    private var signingIn: ASWebAuthenticationSession?
    private var watching: NSKeyValueObservation?

    init(url: URL, proxy: Tailnet.Proxy, page: String?) {
        self.url = url
        self.page = page
        var route = ProxyConfiguration(httpCONNECTProxy: .hostPort(host: .init(proxy.host), port: .init(rawValue: proxy.port)!))
        route.applyCredential(username: proxy.username, password: proxy.password)
        route.matchDomains = [url.host() ?? ""]
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .default()
        configuration.websiteDataStore.proxyConfigurations = [route]
        configuration.allowsInlineMediaPlayback = true
        // 设备列表里靠它认出是 App。
        configuration.applicationNameForUserAgent = "Mobile/15E148 KomoApp/1"
        configuration.userContentController.add(Haptic(), name: "komoHaptic")
        web = PageView(frame: .zero, configuration: configuration)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        web.navigationDelegate = self
        web.uiDelegate = self
        web.isOpaque = false
        web.backgroundColor = .komoSurface
        // 网页自己用 safe-area-inset 留边、自己管滚动。
        web.scrollView.contentInsetAdjustmentBehavior = .never
        web.scrollView.bounces = false
        // iOS 26 起滚动视图默认会把状态栏和底部那一条糊掉，网页的顶栏和左侧列表的圆角会缺一块。
        if #available(iOS 26.0, *) {
            web.scrollView.topEdgeEffect.isHidden = true
            web.scrollView.bottomEdgeEffect.isHidden = true
        }
        #if DEBUG
        web.isInspectable = true
        #endif
        view = web
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        watching = web.observe(\.themeColor) { [weak self] _, _ in
            DispatchQueue.main.async {
                guard let self else { return }
                self.setNeedsStatusBarAppearanceUpdate()
                // 键盘的圆角后面露出来的是它，不跟着换的话浅色时是一块黑。
                self.web.backgroundColor = self.web.themeColor ?? .komoSurface
            }
        }
        web.configuration.websiteDataStore.httpCookieStore.add(self)
        NotificationCenter.default.addObserver(self, selector: #selector(handOverCookie), name: UIApplication.willEnterForegroundNotification, object: nil)
        handOverCookie()
        let request = URLRequest(url: url)
        // 用存着的首页打开，地址和权限都与真的一样；网页自己刷新时照常去取新的。
        if let page, let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: ["Content-Type": "text/html; charset=utf-8", "Referrer-Policy": "no-referrer"]) {
            web.loadSimulatedRequest(request, response: response, responseData: Data(page.utf8))
        } else {
            web.load(request)
        }
    }

    /// 网页切换浅色时会改 `theme-color`；它默认是深色。
    override var preferredStatusBarStyle: UIStatusBarStyle {
        var white: CGFloat = 0
        web.themeColor?.getWhite(&white, alpha: nil)
        return white > 0.5 ? .darkContent : .lightContent
    }

    // MARK: 链接

    private func isKomo(_ target: URL?) -> Bool {
        target?.scheme == url.scheme && target?.host() == url.host() && target?.port == url.port
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        if let target = action.request.url, action.targetFrame?.isMainFrame == true, isKomo(target), target.path() == "/auth/login" {
            signIn(target)
            return .cancel
        }
        guard let target = action.request.url, action.targetFrame?.isMainFrame == true, !isKomo(target), target.scheme != "about" else { return .allow }
        await UIApplication.shared.open(target)
        return .cancel
    }

    /// 新窗口：外面的地址交给系统浏览器；Komo 自己的系统浏览器连不到，在上面盖一层打开。
    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        guard let target = action.request.url else { return nil }
        if isKomo(target) {
            present(UINavigationController(rootViewController: PopupController(url: target, configuration: web.configuration)), animated: true)
        } else {
            UIApplication.shared.open(target)
        }
        return nil
    }

    // MARK: 登录

    /// Google 不许在 App 的网页里登录，所以在系统浏览器里登录，拿一次性的码回来换登录状态。
    /// 码只有和留在这里的 `verifier` 一起才有用，被别的 App 截走也没事。
    private func signIn(_ login: URL) {
        let verifier = Data((0..<32).map { _ in UInt8.random(in: .min ... .max) }).base64URL
        let challenge = Data(SHA256.hash(data: Data(verifier.utf8))).base64URL
        let next = URLComponents(url: login, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "next" }
        let session = ASWebAuthenticationSession(url: login.appending(queryItems: [.init(name: "app", value: challenge)]), callbackURLScheme: "komo") { [weak self] back, _ in
            guard let self else { return }
            signingIn = nil
            // 没有码就是人自己关掉了，留在登录页。
            guard let back, let code = URLComponents(url: back, resolvingAgainstBaseURL: false)?.queryItems?.first(where: { $0.name == "code" }) else { return }
            let items = [code, URLQueryItem(name: "verifier", value: verifier)] + (next.map { [$0] } ?? [])
            web.load(URLRequest(url: url.appending(path: "auth/app").appending(queryItems: items)))
        }
        session.presentationContextProvider = self
        signingIn = session
        session.start()
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor { view.window ?? ASPresentationAnchor() }

    func cookiesDidChange(in cookieStore: WKHTTPCookieStore) { handOverCookie() }

    @objc private func handOverCookie() {
        web.configuration.websiteDataStore.httpCookieStore.getAllCookies { [url] cookies in
            let session = cookies.first { $0.name == "komo_session" && $0.domain == url.host() }
            Task { try? await Tailnet.signedIn(session.map { "\($0.name)=\($0.value)" } ?? "") }
        }
    }

    // MARK: 出错

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        // 取消不算：点外部链接、连续跳转都会走到这里。
        let error = error as NSError
        if error.domain == NSURLErrorDomain, error.code == NSURLErrorCancelled { return }
        if error.domain == "WebKitErrorDomain", error.code == 102 { return }
        onFailure?(error.localizedDescription)
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        if response.isForMainFrame, let http = response.response as? HTTPURLResponse, http.statusCode == 403 || http.statusCode >= 500 {
            onFailure?(http.statusCode == 403
                ? String(localized: "Komo 不接受这个地址。检查 Komo 设置里的公开地址。")
                : String(localized: "Komo 现在没有回应，过一会儿再试。"))
            return .cancel
        }
        return .allow
    }

    /// 后台时 iOS 可能收走网页进程，不重新加载就是一片空白。
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        webView.reload()
    }
}

/// 网页里长按消息时震一下：iPhone 的网页自己不能震。
private final class Haptic: NSObject, WKScriptMessageHandler {
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
    }
}

private final class PageView: WKWebView {
    /// 键盘上方那条带上下箭头和对勾的栏，系统给网页输入框加的。
    override var inputAccessoryView: UIView? { nil }
}

private extension Data {
    var base64URL: String {
        base64EncodedString().replacing("+", with: "-").replacing("/", with: "_").replacing("=", with: "")
    }
}

private final class PopupController: UIViewController {
    init(url: URL, configuration: WKWebViewConfiguration) {
        super.init(nibName: nil, bundle: nil)
        let web = WKWebView(frame: .zero, configuration: configuration)
        web.load(URLRequest(url: url))
        view = web
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak self] _ in self?.dismiss(animated: true) })
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }
}
