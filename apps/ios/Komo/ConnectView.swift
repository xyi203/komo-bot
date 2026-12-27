import SafariServices
import SwiftUI

/// 网页打开之前的那几步。
struct ConnectView: View {
    @ObservedObject var connection: Connection
    @State private var signingIn = false

    var body: some View {
        VStack(spacing: 28) {
            Spacer()
            content
            Spacer()
        }
        .frame(maxWidth: 360)
        .padding(.horizontal, 28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(.komoSurface))
        .foregroundStyle(Color(.komoText))
        .environment(\.colorScheme, .dark)
        .sheet(isPresented: $signingIn) {
            if case let .signedOut(url?) = connection.phase { SafariView(url: url).ignoresSafeArea() }
        }
        .onChange(of: connection.phase) { _, phase in
            // 登录完成后浏览器页自己收起来。
            if case .signedOut = phase { return }
            signingIn = false
        }
    }

    @ViewBuilder private var content: some View {
        switch connection.phase {
        case .connecting, .browsing:
            waiting("正在连接")
        case .searching:
            waiting("正在找你的电脑")
        case let .signedOut(url):
            message("连上你的 Komo", "用电脑上 Komo 登录的那个 Tailscale 账号登录，只要一次，手机不用另装 Tailscale。")
            Button("登录 Tailscale") { signingIn = true }
                .buttonStyle(Primary())
                .disabled(url == nil)
        case .needsApproval:
            message("等管理员批准", "你的 Tailscale 网络要先批准新设备。在 Tailscale 后台批准后，这里会自动继续。")
            ProgressView()
        case let .choosing(computers) where computers.isEmpty:
            message("没找到 Komo", "确认电脑开着，Komo 的“设置 › 通用 › 用手机访问”已打开，两边登录的是同一个 Tailscale 账号。")
            Button("再找一次") { connection.start() }.buttonStyle(Primary())
            signOut
        case let .choosing(computers):
            message("打开哪一台", nil)
            VStack(spacing: 10) {
                ForEach(computers, id: \.self) { computer in
                    Button(computer.name) { connection.open(computer) }.buttonStyle(Primary())
                }
            }
            signOut
        case let .failed(reason):
            message("连不上 Komo", reason)
            Button("再试一次") { connection.start() }.buttonStyle(Primary())
            Button("换一台电脑") { connection.choose() }.foregroundStyle(Color(.komoMuted))
            signOut
        }
    }

    private var signOut: some View {
        Button("退出 Tailscale 登录") { connection.signOut() }.foregroundStyle(Color(.komoMuted))
    }

    private func waiting(_ title: LocalizedStringKey) -> some View {
        VStack(spacing: 16) {
            ProgressView()
            Text(title).foregroundStyle(Color(.komoMuted))
        }
    }

    private func message(_ title: LocalizedStringKey, _ detail: String?) -> some View {
        VStack(spacing: 12) {
            Text(title).font(.title2.weight(.semibold))
            if let detail {
                Text(LocalizedStringKey(detail)).font(.callout).foregroundStyle(Color(.komoMuted))
            }
        }
        .multilineTextAlignment(.center)
    }
}

private struct Primary: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.medium))
            .frame(maxWidth: .infinity, minHeight: 50)
            .background(Color(.komoText), in: .capsule)
            .foregroundStyle(Color(.komoSurface))
            .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.4)
    }
}

/// 登录页要用系统浏览器组件：Google 等账号不许在普通网页视图里登录。
private struct SafariView: UIViewControllerRepresentable {
    let url: URL
    func makeUIViewController(context: Context) -> SFSafariViewController { SFSafariViewController(url: url) }
    func updateUIViewController(_ controller: SFSafariViewController, context: Context) {}
}
