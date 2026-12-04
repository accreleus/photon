import SwiftUI
import GameController
import QuasarCore
import QuasarPlayerKit

/// The native event owner switches UIKit controller navigation off only during gameplay.
struct TVEventHost: UIViewControllerRepresentable {
    @ObservedObject var model: TVPlayer
    func makeUIViewController(context: Context) -> TVEventController {
        TVEventController(model: model)
    }
    func updateUIViewController(_ controller: TVEventController, context: Context) {
        controller.controllerUserInteractionEnabled = !model.gameplayActive
    }
}

final class TVEventController: GCEventViewController {
    private let host: UIHostingController<TVRootView>
    init(model: TVPlayer) {
        host = UIHostingController(rootView: TVRootView(model: model))
        super.init(nibName: nil, bundle: nil)
        controllerUserInteractionEnabled = !model.gameplayActive
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    override func viewDidLoad() {
        super.viewDidLoad()
        addChild(host)
        host.view.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(host.view)
        NSLayoutConstraint.activate([
            host.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            host.view.topAnchor.constraint(equalTo: view.topAnchor),
            host.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        host.didMove(toParent: self)
    }
}

struct TVAppDetail: View {
    @ObservedObject var model: TVPlayer
    let app: LibraryApp
    @FocusState private var playFocused: Bool
    var body: some View {
        HStack(spacing: 65) {
            TVArtwork(url: app.coverUrl, title: app.name, serverURL: model.serverURL, policy: model.artworkPolicy)
                .frame(width: 360, height: 540).clipShape(RoundedRectangle(cornerRadius: 20))
            VStack(alignment: .leading, spacing: 30) {
                Text(app.name).font(.largeTitle.bold())
                Text("Requested: " + model.requestedSummary(appId: app.id)).font(.title3).foregroundStyle(.secondary)
                Text("Stream from your Quasar host to this Apple TV.").foregroundStyle(.secondary)
                HStack(spacing: 35) {
                    Button("Play") { Task { await model.launch(app.id) } }.focused($playFocused).disabled(model.busy || model.loadingLaunchSettings)
                    Button("Launch settings") { model.showingLaunchSettings = true }
                    Button("Back to library") { model.selectedApp = nil }
                }
                if let problem = model.state.problem {
                    Text(problem.message).font(.callout)
                        .foregroundStyle(ProblemTone(problem: problem) == .notice ? Color.secondary : Color.orange)
                }
            }.frame(maxWidth: 1100, alignment: .leading)
        }.padding(70)
            .onAppear { playFocused = true }
            .task(id: app.id) { await model.prepareLaunchSettings() }
    }
}

struct TVSessionHUD: View {
    @ObservedObject var model: TVPlayer
    @FocusState private var focus: Control?
    private enum Control: Hashable { case resume, cancel, end }
    private func codecName(_ codec: FfiCodec?) -> String {
        switch codec {
        case .h264: "H.264"
        case .h265: "HEVC"
        case .av1: "AV1"
        case nil: "Codec unknown"
        }
    }
    var body: some View {
        ZStack {
            Color.black.opacity(0.65).ignoresSafeArea()
            VStack(spacing: 28) {
                if model.confirmingEnd {
                    Text("End this session?").font(.title.bold())
                    Text("Your running app will stop and the host will be released.")
                    HStack(spacing: 35) {
                        Button("Cancel") { model.confirmingEnd = false }.focused($focus, equals: .cancel)
                        Button(role: .destructive) { Task { await model.endSession() } } label: {
                            Text("End session").foregroundStyle(.white)
                        }
                        .tint(.red)
                            .focused($focus, equals: .end)
                    }
                } else {
                    Text("Session controls").font(.title.bold())
                    Text("Requested: " + model.requestedStreamSummary).font(.callout).foregroundStyle(.secondary)
                    if let stream = model.state.session?.stream {
                        Text("Negotiated: \(stream.externalWidth ?? stream.width)×\(stream.externalHeight ?? stream.height) · \(stream.fps) fps · \(codecName(stream.codec)) · \(stream.bitrateKbps) kbps").font(.callout)
                    }
                    HStack(spacing: 35) {
                        Button("Resume") { model.resume() }.focused($focus, equals: .resume)
                        Button("End session") { model.confirmingEnd = true }
                    }
                    #if targetEnvironment(simulator)
                    Text("Press controller Menu or remote Back to open these controls.").font(.callout)
                    #else
                    Text("Hold controller Start/Menu or press remote Back to open these controls.").font(.callout)
                    #endif
                }
            }.padding(55).background(.regularMaterial, in: RoundedRectangle(cornerRadius: 28))
        }
        .onAppear { focus = model.confirmingEnd ? .cancel : .resume }
        .onChange(of: model.confirmingEnd) { _, confirming in focus = confirming ? .cancel : .resume }
    }
}

extension FfiPlaybackPhase {
    var tvTitle: String {
        switch self {
        case .launching, .assigned, .starting: return "Starting your app…"
        case .queued: return "Waiting for a host…"
        case .connecting, .signaling, .waitingForFirstFrame: return "Connecting…"
        case .playing: return "Playing"
        case .reconnecting, .reattaching: return "Reconnecting…"
        case .hostLost, .failover: return "Waiting for your host…"
        case .swapping: return "Switching apps…"
        case .stopping: return "Ending session…"
        case .stopped: return "Session ended"
        case .failed: return "Connection interrupted"
        case .rejected: return "Unable to start"
        case .takenOver: return "Session opened on another device"
        }
    }
}
