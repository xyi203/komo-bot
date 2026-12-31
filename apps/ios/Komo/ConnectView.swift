import SwiftUI

/// 网页打开之前的那几步。
struct ConnectView: View {
    @ObservedObject var connection: Connection
    @State private var address = ""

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
    }

    @ViewBuilder private var content: some View {
        switch connection.phase {
        case let .welcome(problem):
            message("连上你的 Komo", "填上 Komo 的地址，下一步用你的账号登录。")
            VStack(spacing: 10) {
                TextField("", text: $address, prompt: Text(verbatim: "komo.example.com").foregroundStyle(Color(.komoMuted)))
                    .keyboardType(.URL)
                    .textContentType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.go)
                    .onSubmit { connection.connect(to: address) }
                    .accessibilityLabel("Komo 的地址")
                    .padding(.horizontal, 20)
                    .frame(minHeight: 50)
                    .background(Color(.komoText).opacity(0.08), in: .capsule)
                Button("继续") { connection.connect(to: address) }
                    .buttonStyle(Primary())
                    .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            .onAppear { if address.isEmpty { address = connection.address?.host() ?? "" } }
            if let problem {
                Text(verbatim: problem).font(.callout).multilineTextAlignment(.center)
            }
        case .connecting, .browsing:
            VStack(spacing: 16) {
                ProgressView()
                Text("正在连接").foregroundStyle(Color(.komoMuted))
            }
        case let .failed(reason):
            message("连不上 Komo", reason)
            Button("再试一次") { connection.start() }.buttonStyle(Primary())
            if Connection.preset == nil {
                Button("换一台电脑") { connection.welcome() }.foregroundStyle(Color(.komoMuted))
            }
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
