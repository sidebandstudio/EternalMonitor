import CoreGraphics

/// A region of the monitor already selected on the computer. Fractions of
/// unused space keep the two ends reachable even after the region changes size.
/// This never changes the Windows display arrangement or the local ink.
struct TabletTarget: Equatable {
    var width = 1.0
    var height = 1.0
    var horizontal = 0.5
    var vertical = 0.5

    static let minimum = 0.05

    var unitRect: CGRect {
        func length(_ value: Double) -> Double {
            value.isFinite ? min(1, max(Self.minimum, value)) : 1
        }
        func offset(_ fraction: Double, _ length: Double) -> Double {
            (1 - length) * (fraction.isFinite ? min(1, max(0, fraction)) : 0.5)
        }
        let w = length(width), h = length(height)
        return CGRect(x: offset(horizontal, w), y: offset(vertical, h), width: w, height: h)
    }

    func rect(in size: CGSize) -> CGRect {
        let box = unitRect
        return CGRect(x: size.width * box.minX, y: size.height * box.minY,
                      width: size.width * box.width, height: size.height * box.height)
    }

    /// Project only the outgoing coordinates. Pressure, tilt, clocks,
    /// mapping epochs, contact numbers and the local preview are unchanged.
    func point(x: UInt16, y: UInt16) -> TouchRelayMachine.Point {
        let box = unitRect
        func project(_ value: UInt16, _ start: CGFloat, _ span: CGFloat) -> UInt16 {
            UInt16(clamping: Int((start * CGFloat(UInt16.max) + span * CGFloat(value)).rounded()))
        }
        return .init(x: project(x, box.minX, box.width), y: project(y, box.minY, box.height))
    }

    func project(_ event: WireInputEvent) -> WireInputEvent {
        guard width != 1 || height != 1 else { return event }
        var mapped = event
        let position = point(x: event.xNorm, y: event.yNorm)
        mapped.xNorm = position.x
        mapped.yNorm = position.y
        return mapped
    }
}
