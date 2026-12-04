import SwiftUI
import QuasarPlayerKit

/// The library search field, restyled as a pill that widens on focus (handoff `.search`
/// grammar: "widens on focus, 280→340px"; scaled here for the library header).
struct SearchPillField: View {
    @Binding var text: String
    var placeholder: String = "Search apps…"
    /// Owned by the presenter (`LibraryView`) rather than this view, so a keyboard shortcut
    /// outside this field's own view tree can focus it -- web-parity finding (#62 item 7): the
    /// web client's `/` shortcut jumps focus straight to the topbar search input from anywhere
    /// on the page (`useHomeKeys.ts`); nothing here could do that while this state was private.
    var focused: FocusState<Bool>.Binding
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: QuasarSpacing.s2) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(QuasarTheme.textTertiary)
                .font(.system(size: 12))
            TextField(placeholder, text: $text)
                .textFieldStyle(.plain)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                .foregroundStyle(QuasarTheme.textPrimary)
                .focused(focused)
                .accessibilityLabel(placeholder)
        }
        .padding(.horizontal, QuasarSpacing.s3)
        .frame(height: QuasarSpacing.s7)
        .frame(width: focused.wrappedValue ? 320 : 220)
        .background(.ultraThinMaterial)
        .background(RoundedRectangle(cornerRadius: QuasarRadius.pill).fill(QuasarTheme.Glass.control))
        .clipShape(RoundedRectangle(cornerRadius: QuasarRadius.pill))
        .overlay(
            RoundedRectangle(cornerRadius: QuasarRadius.pill)
                .stroke(focused.wrappedValue ? QuasarTheme.accent : QuasarTheme.Glass.border, lineWidth: focused.wrappedValue ? 1.5 : 1)
        )
        .overlay(
            RoundedRectangle(cornerRadius: QuasarRadius.pill)
                .stroke(QuasarTheme.Accent.soft, lineWidth: focused.wrappedValue ? 3 : 0)
                .padding(-1.5)
        )
        .quasarAnimation(QuasarMotion.ease(), reduceMotion: reduceMotion, value: focused.wrappedValue)
    }
}
