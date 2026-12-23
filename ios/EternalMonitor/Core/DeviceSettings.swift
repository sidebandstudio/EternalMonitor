import UIKit

/// This device's own settings, as a paired PC shows them and asks to change
/// them. They are kept here, so what is here is true: a change made on this
/// device always wins over one the PC made before it knew.
struct DeviceSettings: Equatable {
    enum Kind: UInt8, CaseIterable {
        case touch = 1, screenOn, drawWith, drawingArea, frameRate, liveNumbers, commandKey, drawingMode, name
    }

    typealias Values = [Kind: Data]

    private(set) var values: Values = [:]
    private(set) var handled: UInt32 = 0
    private(set) var revision: UInt32 = 0
    /// The revision each setting was last changed in, on this device.
    private var changedHere: [Kind: UInt32] = [:]

    /// A new session counts afresh.
    init(_ values: Values = [:]) { self.values = values }

    /// How the settings are now. True when something changed on this device.
    mutating func update(_ now: Values) -> Bool {
        guard now != values else { return false }
        revision &+= 1
        for kind in Kind.allCases where now[kind] != values[kind] { changedHere[kind] = revision }
        values = now
        return true
    }

    /// What the PC wants and may have, oldest first. Each wish counts once,
    /// however often it comes.
    mutating func take(_ ask: DeviceAsk, fixed: Set<Kind>) -> [(kind: Kind, value: Data)] {
        var taken: [(kind: Kind, value: Data)] = []
        for wish in ask.wishes.sorted(by: { Self.newer($1.number, than: $0.number) }) where Self.newer(wish.number, than: handled) {
            handled = wish.number
            guard let kind = Kind(rawValue: wish.kind), !fixed.contains(kind), Self.accepts(kind, wish.value),
                  changedHere[kind].map({ Self.newer($0, than: wish.revision) }) != true else { continue }
            values[kind] = wish.value
            taken.append((kind, wish.value))
        }
        if !taken.isEmpty { revision &+= 1 }
        return taken
    }

    func state(flags: UInt8, preferredFPS: UInt8, fixed: Set<Kind>) -> DeviceState {
        DeviceState(flags: flags, preferredFPS: preferredFPS, handled: handled, revision: revision,
                    settings: Kind.allCases.compactMap { kind in
                        values[kind].map { DeviceSetting(kind: kind.rawValue, can: !fixed.contains(kind), value: $0) }
                    })
    }

    private static func accepts(_ kind: Kind, _ value: Data) -> Bool {
        if kind == .name { return String(data: value, encoding: .utf8) != nil }
        guard value.count == 1, let number = value.first.map(Int.init) else { return false }
        return switch kind {
        case .touch, .screenOn, .liveNumbers, .drawingMode: number <= 1
        case .drawWith, .commandKey: number == 1 || number == 2
        case .drawingArea: areas.contains(number)
        case .frameRate: number == FrameRate.automatic || FrameRate.choices.contains(number)
        case .name: false
        }
    }

    /// In percent of the device.
    static let areas = 20...100

    /// Numbers wrap.
    private static func newer(_ a: UInt32, than b: UInt32) -> Bool { Int32(bitPattern: a &- b) > 0 }
}

// MARK: - Where they are kept

extension DeviceSettings {
    static func current(_ defaults: UserDefaults = .standard) -> Values {
        func byte(_ value: Int) -> Data { Data([UInt8(clamping: value)]) }
        func flag(_ on: Bool) -> Data { byte(on ? 1 : 0) }
        let area = defaults.object(forKey: "tablet.scale") == nil ? 1 : defaults.double(forKey: "tablet.scale")
        return [
            .touch: flag(defaults.flag(forKey: "controlPC")),
            .screenOn: flag(defaults.flag(forKey: "keepScreenAwake")),
            .drawWith: byte(defaults.string(forKey: "tablet.tool") == TabletTool.finger.rawValue ? 2 : 1),
            .drawingArea: byte(min(areas.upperBound, max(areas.lowerBound, Int((area * 100).rounded())))),
            .frameRate: byte(defaults.frameRatePreference()),
            .liveNumbers: flag(defaults.flag(forKey: "showHUD")),
            .commandKey: byte(defaults.flag(forKey: "commandAsControl") ? 1 : 2),
            .drawingMode: flag(defaults.bool(forKey: "drawingMode")),
            .name: Data(DeviceName.current(defaults).utf8),
        ]
    }

    /// `value` is one that `take` let through.
    static func set(_ kind: Kind, _ value: Data, _ defaults: UserDefaults = .standard) {
        let number = Int(value.first ?? 0)
        switch kind {
        case .touch: defaults.set(number == 1, forKey: "controlPC")
        case .screenOn: defaults.set(number == 1, forKey: "keepScreenAwake")
        case .drawWith: defaults.set((number == 2 ? TabletTool.finger : .pencil).rawValue, forKey: "tablet.tool")
        case .drawingArea: defaults.set(Double(number) / 100, forKey: "tablet.scale")
        case .frameRate: defaults.set(number, forKey: "targetFPS")
        case .liveNumbers: defaults.set(number == 1, forKey: "showHUD")
        case .commandKey: defaults.set(number == 1, forKey: "commandAsControl")
        case .drawingMode: defaults.set(number == 1, forKey: "drawingMode")
        case .name: defaults.set(DeviceName.clean(String(decoding: value, as: UTF8.self)), forKey: DeviceName.key)
        }
    }
}

/// What this device is called on the PC. The system tells an app only
/// "iPad", so people can name it on the PC.
enum DeviceName {
    static let key = "deviceName"

    static func current(_ defaults: UserDefaults = .standard, system: String = UIDevice.current.name) -> String {
        let own = clean(defaults.string(forKey: key) ?? "")
        return own.isEmpty ? system : own
    }

    /// One line without control characters, no longer than fits a message. It
    /// neither starts nor ends with what can't be seen (`clean_name` on the PC).
    static func clean(_ name: String) -> String {
        var line = String(String.UnicodeScalarView(name.unicodeScalars.filter { $0.properties.generalCategory != .control }))
            .trimmingCharacters(in: unseen)
        while line.utf8.count > Hello2.maxNameLength { line.removeLast() }
        return line.trimmingCharacters(in: unseen)
    }

    /// Spaces, and what only joins or directs the letters beside it.
    private static let unseen = CharacterSet.whitespacesAndNewlines
        .union(CharacterSet(charactersIn: "\u{AD}\u{FEFF}"))
        .union(CharacterSet(charactersIn: "\u{200B}"..."\u{200F}"))
        .union(CharacterSet(charactersIn: "\u{202A}"..."\u{202E}"))
        .union(CharacterSet(charactersIn: "\u{2060}"..."\u{206F}"))
}
