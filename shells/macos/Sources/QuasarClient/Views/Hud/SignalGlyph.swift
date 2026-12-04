import SwiftUI
import QuasarPlayerKit

/// The rest pill's 4-bar signal-quality glyph (UI-parity gap report §1.1), leading the collapsed
/// pill the same way web's `<Signal quality={...}>` does. `filled` (0-4) comes from
/// `SignalQuality.bars(...)` — see that type's doc comment for how this differs from web's own
/// `signalQuality()` estimator.
struct SignalGlyph: View {
    let filled: Int

    var body: some View {
        HStack(alignment: .bottom, spacing: 2) {
            ForEach(0..<4, id: \.self) { index in
                RoundedRectangle(cornerRadius: 1)
                    .fill(index < filled ? QuasarTheme.State.success.text : QuasarTheme.textQuaternary.opacity(0.4))
                    .frame(width: 3, height: barHeight(for: index))
            }
        }
        .frame(width: 16, height: 12, alignment: .bottom)
        .accessibilityHidden(true) // the pill's own accessibilityLabel carries the spoken reading
    }

    /// Ascending bar heights, shortest-first, matching web's 4-bar signal icon proportions.
    private func barHeight(for index: Int) -> CGFloat {
        [5, 7, 9, 12][index]
    }

    /// A spoken description for the enclosing pill's `accessibilityLabel` to fold in.
    static func accessibilityDescription(filled: Int) -> String {
        "Signal \(filled) of 4 bars"
    }
}
