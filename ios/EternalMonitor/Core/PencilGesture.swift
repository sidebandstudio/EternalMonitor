/// What a Pencil can do besides drawing.
enum PencilGesture: String, CaseIterable {
    case squeeze, doubleTap

    /// The Pencil Pro has both, and the second generation only the double-tap.
    /// An iPad from after this version is taken to fit the newest.
    static func fitting(model: String) -> Set<PencilGesture> {
        let numbers = model.dropFirst(4).split(separator: ",").compactMap { Int($0) }
        guard model.hasPrefix("iPad"), numbers.count == 2 else { return [] }
        return switch (numbers[0], numbers[1]) {
        case (...7, _), (11, _), (12, _), (13, 18...), (15, 7...8): []
        case (8, _), (13, _), (14, ...6): [.doubleTap]
        default: [.squeeze, .doubleTap]
        }
    }
}
