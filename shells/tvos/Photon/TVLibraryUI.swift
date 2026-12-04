import SwiftUI
import QuasarPlayerKit

/// Uses the shared artwork URL resolution and certificate evaluator. Artwork requests carry
/// no account token, including when the catalog points at an external artwork provider.
struct TVArtwork: View {
    let url: String?
    let title: String
    let serverURL: String
    let policy: Keychain.SecurityPolicy
    @State private var image: UIImage?

    var body: some View {
        GeometryReader { geometry in
            ZStack {
                LinearGradient(colors: [Color.indigo.opacity(0.65), Color(white: 0.10)], startPoint: .topLeading, endPoint: .bottomTrailing)
                Text(String(title.prefix(1)).uppercased()).font(.system(size: 72, weight: .semibold)).foregroundStyle(.white.opacity(0.7))
                if let image {
                    Image(uiImage: image).resizable().scaledToFill()
                        .frame(width: geometry.size.width, height: geometry.size.height).clipped()
                }
            }.frame(width: geometry.size.width, height: geometry.size.height)
        }
        .clipped().accessibilityHidden(true)
        .task(id: url) {
            image = nil
            guard let url, let address = URL(string: url), address.scheme == "https" else { return }
            let host = URL(string: serverURL)?.host
            let pin = policy.pinnedCertificate
            let evaluator = ServerTrustEvaluator { challengeHost in challengeHost == host ? pin : nil }
            let session = URLSession(configuration: .ephemeral, delegate: evaluator, delegateQueue: nil)
            defer { session.invalidateAndCancel() }
            do {
                let (data, response) = try await session.data(from: address)
                guard !Task.isCancelled, let response = response as? HTTPURLResponse,
                      (200..<300).contains(response.statusCode),
                      response.mimeType?.hasPrefix("image/") == true else { return }
                image = UIImage(data: data)
            } catch { /* Keep the title fallback for missing or unavailable art. */ }
        }
    }
}

struct TVLibraryView: View {
    @ObservedObject var model: TVPlayer
    @State private var search = ""
    @State private var searching = false
    @State private var accountOpen = false
    @FocusState private var focusedApp: String?
    @FocusState private var searchFocused: Bool
    private var apps: [LibraryApp] {
        search.isEmpty ? model.apps : model.apps.filter { $0.name.localizedCaseInsensitiveContains(search) }
    }
    private var accountName: String {
        if case let .signedIn(account, _) = model.state.authentication { return account.username }
        return "Account"
    }
    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            ZStack {
                HStack(spacing: 18) {
                    Button { accountOpen = true } label: {
                        Image(systemName: "person.crop.circle.fill").font(.system(size: 38))
                    }.accessibilityLabel("Account: " + accountName)
                    Spacer()
                    TimelineView(.periodic(from: .now, by: 60)) { context in
                        Text(context.date, format: .dateTime.hour().minute())
                            .font(.title3.weight(.medium)).monospacedDigit()
                    }.accessibilityLabel("Current time")
                }
                HStack(spacing: 22) {
                    Button { searching = false; search = "" } label: { Label("Library", systemImage: "square.grid.2x2") }
                    Button { searching.toggle() } label: { Label("Search", systemImage: "magnifyingglass") }
                    Button { model.showingSettings = true } label: { Label("Settings", systemImage: "gearshape") }
                }
                .labelStyle(.iconOnly)
                .padding(.horizontal, 24).padding(.vertical, 12)
                .background(.regularMaterial, in: Capsule())
            }.padding(.horizontal, 20).padding(.bottom, 12)
            if searching {
                TextField("Search your library", text: $search)
                    .font(.title3)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .padding(.horizontal, 20)
                    .focused($searchFocused)
            }
            if model.loadingLibrary && model.apps.isEmpty {
                Spacer(); ProgressView("Loading your library…").frame(maxWidth: .infinity); Spacer()
            } else if apps.isEmpty {
                Spacer()
                VStack(spacing: 16) {
                    Image(systemName: "square.grid.2x2").font(.system(size: 52)).foregroundStyle(.secondary)
                    Text(search.isEmpty ? "No apps available" : "No matching apps").font(.title2)
                    Text(search.isEmpty ? "Apps shared with this account will appear here." : "Try another title.")
                        .foregroundStyle(.secondary)
                    Button("Refresh library") { Task { await model.loadLibrary() } }.disabled(model.loadingLibrary)
                }.frame(maxWidth: .infinity)
                Spacer()
            } else {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 230, maximum: 280), spacing: 24)], spacing: 24) {
                        ForEach(apps, id: \.id) { app in
                            Button { Task { await model.launch(app.id) } } label: {
                                TVLibraryCover(app: app, model: model, focused: focusedApp == app.id)
                            }
                            .buttonStyle(.card)
                            .focused($focusedApp, equals: app.id)
                            .disabled(model.busy || model.loadingLaunchSettings)
                            .accessibilityLabel(app.name)
                            .accessibilityHint("Press A to play. Press X for game options.")
                        }
                    }.padding(20)
                }
            }
            if model.focusedLibraryApp != nil {
                HStack(spacing: 24) {
                    ControllerHint(symbol: "A", label: "Play")
                    ControllerHint(symbol: "X", label: "Game options")
                    Spacer()
                }.padding(.horizontal, 20).accessibilityElement(children: .combine)
            }
            // A session the server ended for a reason (a revoked entitlement) is a notice, not an
            // error (ACC-129).
            if let problem = model.state.problem {
                Text(problem.message).font(.callout)
                    .foregroundStyle(ProblemTone(problem: problem) == .notice ? Color.secondary : Color.orange)
            }
            if !model.message.isEmpty { Text(model.message).font(.callout).foregroundStyle(.secondary) }
        }
        .padding(.horizontal, 55).padding(.vertical, 36)
        .onChange(of: focusedApp) { _, id in
            model.focusedLibraryApp = id.flatMap { id in model.apps.first { $0.id == id } }
        }
        .onChange(of: searchFocused) { _, focused in
            model.libraryOverlayActive = focused || accountOpen
            if focused { model.focusedLibraryApp = nil }
        }
        .onChange(of: accountOpen) { _, open in
            model.libraryOverlayActive = open || searchFocused
            if open { model.focusedLibraryApp = nil }
        }
        .onDisappear { model.libraryOverlayActive = false }
        .sheet(isPresented: $accountOpen) {
            VStack(spacing: 26) {
                Image(systemName: "person.crop.circle.fill").font(.system(size: 88))
                Text(accountName).font(.title.bold())
                Text(URL(string: model.serverURL)?.host ?? "Quasar").foregroundStyle(.secondary)
                Text("Active account").font(.callout).foregroundStyle(.secondary)
                Button { accountOpen = false; Task { await model.signOut() } } label: {
                    Text("Sign out").foregroundStyle(.white)
                }.tint(.red)
                Button("Done") { accountOpen = false }
            }.padding(60)
        }
    }
}

private struct TVLibraryCover: View {
    let app: LibraryApp
    @ObservedObject var model: TVPlayer
    let focused: Bool
    var body: some View {
        TVArtwork(url: app.coverUrl, title: app.name, serverURL: model.serverURL, policy: model.artworkPolicy)
            .aspectRatio(2.0 / 3.0, contentMode: .fit)
            .overlay(alignment: .bottomLeading) {
                if focused {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(app.name).font(.headline).lineLimit(3)
                        Text("A Play  ·  X Options").font(.system(size: 18, weight: .medium))
                    }
                    .foregroundStyle(.white)
                    .padding(18).padding(.top, 28)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(LinearGradient(colors: [.clear, .black.opacity(0.95)], startPoint: .top, endPoint: .bottom))
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 14))
            .overlay {
                RoundedRectangle(cornerRadius: 14).strokeBorder(.white, lineWidth: focused ? 3 : 0)
            }
    }
}

private struct ControllerHint: View {
    let symbol: String
    let label: String
    var body: some View {
        HStack(spacing: 9) {
            Text(symbol).font(.system(size: 18, weight: .bold)).frame(width: 34, height: 34)
                .background(.white, in: Circle()).foregroundStyle(.black)
            Text(label).font(.callout.weight(.medium)).foregroundStyle(.secondary)
        }
    }
}
