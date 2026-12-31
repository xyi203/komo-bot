import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        // 对面断开后再写套接字会收到 SIGPIPE，默认动作是结束 App。
        signal(SIGPIPE, SIG_IGN)
        return true
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private let connection = Connection()

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.rootViewController = RootController(connection: connection)
        window.makeKeyAndVisible()
        self.window = window
        // 预先写入了地址的不给换，也就没有这一项。
        UIApplication.shared.shortcutItems = Connection.preset != nil ? [] : [
            UIApplicationShortcutItem(type: "choose", localizedTitle: String(localized: "换一台电脑"), localizedSubtitle: nil, icon: .init(systemImageName: "desktopcomputer")),
        ]
        if options.shortcutItem != nil { connection.welcome() } else { connection.start() }
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        connection.resume()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        connection.pause()
    }

    /// 长按图标的「换一台电脑」：网页占满整个屏幕，外壳自己的操作只能从这里进。
    func windowScene(_ scene: UIWindowScene, performActionFor item: UIApplicationShortcutItem, completionHandler: @escaping (Bool) -> Void) {
        connection.welcome()
        completionHandler(true)
    }
}
