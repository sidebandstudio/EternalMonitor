import SwiftUI

/// A scale drawing. It does not capture the screen or inject any input.
/// The ordinary controls below it provide the same choices without dragging.
struct DrawingAreaMap: View {
    let area: TabletLayout
    let target: TabletTarget
    let monitor: Bool
    let available: CGSize
    let display: CGSize
    let moved: (Double?, Double?) -> Void
    @State private var origin: CGPoint?

    var body: some View {
        GeometryReader { proxy in
            let size = monitor ? display : available
            if size.width > 0 && size.height > 0 && display.width > 0 && display.height > 0 {
                let scale = min(proxy.size.width / size.width, proxy.size.height / size.height)
                let box = CGSize(width: size.width * scale, height: size.height * scale)
                let frame = monitor ? target.rect(in: box)
                                : area.rect(in: box, display: target.rect(in: display).size)
                ZStack(alignment: .topLeading) {
                    RoundedRectangle(cornerRadius: 8)
                        .fill(Theme.surfaceRaised)
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Theme.borderStrong))
                    RoundedRectangle(cornerRadius: 6)
                        .fill(Theme.accent.opacity(0.14))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Theme.accent, lineWidth: 1.5))
                        .overlay {
                            if min(frame.width, frame.height) >= 28 {
                                Image(systemName: monitor ? "cursorarrow" : "pencil.tip")
                                    .font(.system(size: 16)).foregroundStyle(Theme.accent)
                            }
                        }
                        .frame(width: frame.width, height: frame.height)
                        .position(x: frame.midX, y: frame.midY)
                }
                .frame(width: box.width, height: box.height)
                .contentShape(Rectangle())
                .gesture(DragGesture(minimumDistance: 0).onChanged { value in
                    let start = origin ?? (frame.contains(value.startLocation) ? frame.origin :
                        CGPoint(x: value.startLocation.x - frame.width / 2, y: value.startLocation.y - frame.height / 2))
                    origin = start
                    let space = CGSize(width: box.width - frame.width, height: box.height - frame.height)
                    moved(space.width > 0.01 ? (start.x + value.translation.width) / space.width : nil,
                          space.height > 0.01 ? (start.y + value.translation.height) / space.height : nil)
                }.onEnded { _ in origin = nil })
                .position(x: proxy.size.width / 2, y: proxy.size.height / 2)
            }
        }
        .frame(height: 112)
        .environment(\.layoutDirection, .leftToRight)
        .accessibilityHidden(true)
        .onChange(of: monitor) { origin = nil }
    }
}
