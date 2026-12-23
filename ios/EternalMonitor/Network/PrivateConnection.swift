import EternalTransportV3
import Foundation

/// A sealed connection to a PC (transport v3), between the link and the rest
/// of the app, which goes on speaking v2.
///
/// For a PC this iPad has a key for, the app's HELLO2 never leaves. It starts
/// a session here, after pairing with the QR code if one was scanned, and the
/// app hears of it as a PC's HELLO_ACK. From then on each message goes out
/// sealed, and what the PC sealed comes back as the v2 datagram it was. A new
/// session under the old one (its keys last 12 hours) goes unseen: the app
/// keeps the id and the message numbers of the first.
///
/// To any other PC, and over the cable, the HELLO2 goes out and says that
/// this iPad knows v3. A PC that does too answers with an offer: it goes on
/// as above, with a key for that PC or after pairing with the offer. Until
/// then, and with every other PC, all datagrams pass as they are.
///
/// Before the code the user typed goes anywhere, this asks whether the PC
/// knows v3, and pairs with it there. Only a PC that doesn't answer gets the
/// code in the HELLO2, unless this iPad had a key for the PC.
///
/// Everything runs on the link's queue.
final class PrivateConnection {
    /// Off until every part of it is there. `-privateConnection YES` turns it on.
    static var isOn: Bool { UserDefaults.standard.bool(forKey: "privateConnection") }

    /// What this iPad lets a PC's screen session do.
    private static let rights: DeviceRights = [.screen, .controls]
    private static let pollMs = 50

    /// The PC, once it is known.
    private(set) var hostId: Id16?
    /// A pairing is done as far as this iPad goes: it holds a key for the PC
    /// with this name. A scanned code can't be used again.
    var onPaired: ((String) -> Void)?
    var onDiagnostic: ((String) -> Void)?

    private let queue: DispatchQueue
    private let isUSB: Bool
    /// Out over the link, and in to the app.
    private let send: (Data) -> Void
    private let deliver: (Data) -> Void
    private let keys: any KeyStore
    private var ring: KeyRing?
    /// A scanned code pairs first; an offer, once no key is left to try.
    private var scan: Invitation?
    private var offer: Invitation?
    private var isOfferUsed = false
    /// Finds out about the PC whose code was typed, and of a wrong code.
    private var exchange: CodeExchange?
    /// The app's HELLO2 it is for.
    private var codeNonce: UInt32 = 0
    /// Of the HELLO2 that went out last.
    private var sentNonce: UInt32 = 0
    private var timer: DispatchSourceTimer?
    private var stopped = false

    private var hello: Hello2?
    private var pairing: PairingClient?
    private var client: Client?
    private var cycle = KeyCycle()
    /// Keys the PC won't start another session with.
    private var spent: Set<Id16> = []
    /// The app speaks to the PC itself: there was no offer yet, it came to
    /// nothing, or the PC whose code was typed doesn't know v3.
    private var speaksV2: Bool
    private let mayFallBack: Bool
    private var takesOffer: Bool

    /// The app's session; 0 before one.
    private var sessionId: UInt32 = 0
    /// Added to a record's counter for the number the app sees.
    private var firstSeq: UInt32 = 0
    private var lastSeq: UInt32 = 0

    /// `hostId`: the PC, if this iPad has a key for it or scanned its code.
    init(hostId: Id16?, scan: Invitation?, isUSB: Bool, keys: any KeyStore, queue: DispatchQueue,
         send: @escaping (Data) -> Void, deliver: @escaping (Data) -> Void) {
        self.hostId = hostId
        self.isUSB = isUSB
        speaksV2 = hostId == nil
        takesOffer = hostId == nil
        mayFallBack = hostId == nil
        self.scan = scan
        self.keys = keys
        self.queue = queue
        self.send = send
        self.deliver = deliver
    }

    deinit { timer?.cancel() }

    /// The session came of an offer: this is the PC the iPad was paired with.
    var isOffered: Bool { offer != nil }
    /// The PC takes sealed connections only, and this iPad has no key for it.
    private(set) var needsPairing = false
    /// The app has a sealed session.
    var hasSession: Bool { sessionId != 0 }

    func stop() {
        queue.async { [self] in
            stopped = true
            timer?.cancel()
            timer = nil
        }
    }

    // MARK: - From the app

    func sendFromApp(_ datagram: Data) {
        guard !stopped else { return }
        guard datagram.count >= ControlHeader.size else { return send(datagram) }
        if Self.type(of: datagram) == .hello2 {
            guard case .hello2(let hello)? = Wire.parseControl(datagram)?.message else { return }
            return start(hello, datagram)
        }
        guard !speaksV2 else { return send(datagram) }
        let bytes = [UInt8](datagram)
        // The session over the other link takes this one's place by itself.
        guard bytes[3] != Wire.PacketType.bye.rawValue || bytes.last != ByeReason.superseded.rawValue else { return }
        guard let record = client?.seal(now: now, innerType: bytes[3], body: Array(bytes[ControlHeader.size...])) else { return }
        send(Data(record))
    }

    /// The app asks for a session, and asks again until it has an answer.
    private func start(_ hello: Hello2, _ datagram: Data) {
        self.hello = hello
        if hello.pairingCode != 0, hello.clientNonce != codeNonce, !isUSB { return enter(hello) }
        guard exchange == nil else { return }
        guard !speaksV2 else {
            guard takesOffer else { return send(datagram) }
            var hello = hello
            hello.protoMax = V3.protocolVersion
            return send(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(hello)))
        }
        if timer == nil { startTimer() }
        if ring == nil, !loadRing() { return answer(.error) }
        if let scan, pairing == nil {
            pair(scan, hello)
        } else if pairing == nil, client.map({ !$0.isConnecting && !$0.isConfirming && $0.liveSession == nil }) ?? true {
            connect()
        }
    }

    // MARK: - From the link

    func receive(_ datagram: Data) {
        guard !stopped else { return }
        guard !speaksV2 else {
            guard takesOffer, datagram.count >= ControlHeader.size else { return deliver(datagram) }
            switch Self.type(of: datagram) {
            case .offer: return take(datagram)
            case .helloAck:
                guard case .helloAck(let ack)? = Wire.parseControl(datagram)?.message else { break }
                if ack.status == .ok { takesOffer = false }
                if ack.status == .versionUnsupported, ack.acceptedVersion == V3.protocolVersion {
                    needsPairing = !isUSB
                    return answer(isUSB ? .error : .unauthorized)
                }
            default: break
            }
            return deliver(datagram)
        }
        let bytes = [UInt8](datagram)
        if !hasSession, bytes.count >= ControlHeader.size, Self.type(of: datagram) == .helloAck {
            // A PC from before v3. Nothing else it says counts.
            guard case .helloAck(let ack)? = Wire.parseControl(datagram)?.message, ack.status == .versionUnsupported,
                  ack.acceptedVersion < V3.protocolVersion, ack.clientNonce == sentNonce else { return }
            return answer(.versionUnsupported)
        }
        if let exchange { act(exchange.handleDatagram(now: now, datagram: bytes) { self.slot(on: $0) }) }
        if let pairing { act(pairing.handleDatagram(now: now, datagram: bytes)) }
        if let client { act(client.handleDatagram(now: now, datagram: bytes, clockUs: clockUs)) }
    }

    private static func type(of datagram: Data) -> Wire.PacketType? {
        Wire.PacketType(rawValue: datagram[datagram.startIndex + 3])
    }

    /// The PC offers a sealed connection.
    private func take(_ datagram: Data) {
        guard let hello, case .offer(let offer)? = Wire.parseControl(datagram)?.message, let hostId = Id16([UInt8](offer.hostId)) else { return }
        // A PC this iPad is paired with shows that it is that one. The cable
        // needs no pairing.
        let isPaired = PairingStore.valid(hello.authToken)
        guard isUSB || offer.withToken == isPaired,
              let invitation = Invitation(offerFrom: hostId, nonceR: Id16([UInt8](offer.nonce))!, secret: [UInt8](offer.secret),
                                          hostVersion: offer.hostVersion, token: offer.withToken ? [UInt8](hello.authToken) : nil)
        else { return }
        takesOffer = false
        self.hostId = hostId
        self.offer = invitation
        guard loadRing() else { return fail() }
        speaksV2 = false
        startTimer()
        connect()
    }

    /// No sealed connection now. A PC that offered one takes the app's HELLO2
    /// as before.
    private func fail() {
        guard offer != nil, !hasSession, let hello else { return answer(.error) }
        onDiagnostic?("Connecting without the PC's offer")
        speaksV2 = true
        client = nil
        send(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(hello)))
    }

    private func startTimer() {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + .milliseconds(Self.pollMs), repeating: .milliseconds(Self.pollMs), leeway: .milliseconds(10))
        timer.setEventHandler { [weak self] in
            guard let self, !self.stopped else { return }
            if let exchange = self.exchange { self.act(exchange.poll(now: self.now)) }
            if let pairing = self.pairing { self.act(pairing.poll(now: self.now)) }
            if let client = self.client { self.act(client.poll(now: self.now, clockUs: self.clockUs)) }
        }
        self.timer = timer
        timer.resume()
    }

    /// Sends what goes out in the clear, or sealed already.
    private func send(_ datagram: [UInt8]) {
        if datagram[3] == Wire.PacketType.hello2.rawValue { sentNonce = datagram.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: ControlHeader.size + 2, as: UInt32.self) } }
        send(Data(datagram))
    }

    // MARK: - The typed code

    /// The user typed the code on the PC's screen.
    private func enter(_ hello: Hello2) {
        codeNonce = hello.clientNonce
        takesOffer = false
        offer = nil
        client = nil
        pairing = nil
        do {
            let exchange = try CodeExchange(now: now, code: hello.pairingCode, version: Self.version)
            self.exchange = exchange
            speaksV2 = false
            if timer == nil { startTimer() }
            send(exchange.message)
        } catch {
            onDiagnostic?("The code couldn't be used: \(error)")
            answer(.error)
        }
    }

    /// This iPad's place on the PC that answered.
    private func slot(on hostId: Id16) -> Id16? {
        self.hostId = hostId
        ring = nil
        cycle = KeyCycle()
        return loadRing() ? ring?.slotId : nil
    }

    private func act(_ outputs: [CodeOutput]) {
        for output in outputs {
            switch output {
            case .send(let datagram):
                send(datagram)
            case .agreed(let invitation):
                guard let hello else { return }
                pair(invitation, hello)
            case .refused(let why):
                onDiagnostic?("The PC turned the code down (\(why))")
                exchange = nil
                pairing = nil
                switch why {
                case .wrong: answer(.unauthorized)
                case .paused: answer(.rateLimited)
                case .closed: answer(.error)
                }
            case .unanswered(let found):
                guard !found, mayFallBack, let hello else {
                    onDiagnostic?("The PC didn't answer the code")
                    break
                }
                exchange = nil
                speaksV2 = true
                send(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(hello)))
            }
        }
    }

    // MARK: - Pairing

    private static var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    }

    private func pair(_ invitation: Invitation, _ hello: Hello2) {
        guard let ring else { return }
        do {
            let pairing = try PairingClient(now: now, invitation: invitation, slotId: ring.slotId, version: Self.version, deviceName: hello.deviceName,
                                            rights: Self.rights, listenPort: hello.listenPort)
            self.pairing = pairing
            send(pairing.message1)
        } catch {
            onDiagnostic?("Pairing couldn't start: \(error)")
            fail()
        }
    }

    private func act(_ outputs: [PairingOutput]) {
        for output in outputs {
            switch output {
            case .send(let datagram):
                send(datagram)
            case .store(let key, let hostName, _):
                store(key, hostName: hostName)
            case .paired(let status):
                onDiagnostic?("Paired with the PC")
                pairing = nil
                change { $0.apply(status) }
                connect()
            case .refused(let reason):
                onDiagnostic?("The PC turned the pairing down (\(reason))")
                pairing = nil
                if let key = ring?.keys.last?.key { change { $0.discardRefusedPairing(key.devId) } }
                fail()
            case .unanswered(let stored):
                onDiagnostic?(stored ? "The PC didn't confirm the pairing: connecting to find out" : "The PC didn't answer the pairing")
                pairing = nil
                if stored { connect() } else if offer != nil { fail() }
            }
        }
    }

    /// Keeps the new key, then tells the PC so. A PC never holds a key this
    /// iPad couldn't store.
    private func store(_ key: ClientKey, hostName: String) {
        guard let pairing, var next = ring else { return }
        exchange = nil
        let replace = next.believedActive
        do {
            guard next.add(key) == .added else { throw KeyStoreError.corrupt }
            try keys.save(next)
        } catch {
            onDiagnostic?("The PC's key wasn't stored on this iPad: \(error)")
            act(pairing.couldNotStore())
            self.pairing = nil
            return fail()
        }
        ring = next
        scan = nil
        onPaired?(hostName)
        act(pairing.stored(now: now, replace: replace))
    }

    // MARK: - The session

    /// Tries the next key for this PC. With none left it wants to pair again.
    private func connect() {
        guard let ring, let hello, let hostId else { return }
        let key = cycle.nextKey(in: ring, excluding: spent)
        if let offer, !isOfferUsed, key == nil || cycle.completedCycles > 0 {
            isOfferUsed = true
            return pair(offer, hello)
        }
        guard let key else {
            onDiagnostic?("This iPad has no key the PC takes")
            return offer == nil ? answer(.unauthorized) : fail()
        }
        let client = client ?? makeClient(hello, hostId, lastTimestamp: ring.lastTimestamp)
        self.client = client
        act(client.connect(now: now, key: key, clockUs: clockUs))
    }

    private func makeClient(_ hello: Hello2, _ hostId: Id16, lastTimestamp: UInt64) -> Client {
        var payload = HelloPayload()
        payload.listenPort = hello.listenPort
        payload.decoderCaps = hello.decoderCaps
        payload.featureCaps = hello.featureCaps
        payload.screenPxW = hello.screenPxW
        payload.screenPxH = hello.screenPxH
        payload.screenPtW = hello.screenPtW
        payload.screenPtH = hello.screenPtH
        payload.refreshHz = hello.refreshHz
        payload.preferredFps = hello.preferredFPS
        payload.deviceId = hello.deviceId
        payload.deviceName = hello.deviceName
        let client = Client(config: ClientConfig(hostId: hostId), hello: payload)
        client.setLastTimestamp(lastTimestamp)
        return client
    }

    private func act(_ outputs: [ClientOutput]) {
        // Kept before anything is sent, as the PC takes each time once.
        if let client, client.lastTimestamp != ring?.lastTimestamp {
            change { $0.lastTimestamp = client.lastTimestamp }
        }
        var tryNext = false
        for output in outputs {
            switch output {
            case .send(let datagram):
                send(datagram)
            case .live(let id, let accept):
                goLive(id, accept)
            case .deliver(_, let counter, let innerType, let body, let draining):
                let isMedia = innerType == V2.mediaType || innerType == V2.audioType
                // An older session's last messages would come out of order.
                guard isMedia || !draining else { break }
                let seq = firstSeq &+ UInt32(truncatingIfNeeded: counter)
                if Int32(bitPattern: seq &- lastSeq) > 0 { lastSeq = seq }
                if let datagram = EternalTransportV3.Wire.v2Datagram(innerType: innerType, body: body, sessionId: sessionId, msgSeq: seq) {
                    deliver(Data(datagram))
                }
            case .status(_, let status):
                change { $0.apply(status) }
            case .refused(_, let status):
                change { $0.apply(status) }
                tryNext = true
            case .pairAgain(let devId):
                spent.insert(devId)
                tryNext = true
            case .attemptFailed:
                tryNext = true
            case .declined(_, let declined):
                answer(HelloStatus(rawValue: declined.status) ?? .error, reason: declined.reason)
            case .closed(_, .hostBye(let reason)):
                sayBye(ByeReason(rawValue: reason) ?? .error)
            case .closed(_, .expired):
                tryNext = true
            case .closed(_, let reason):
                if reason == .liveness { onDiagnostic?("The PC went quiet: starting a new session with it") }
            case .releaseAllInput:
                break
            }
        }
        if tryNext { connect() }
    }

    private func goLive(_ id: UInt32, _ accept: Accept) {
        firstSeq = lastSeq &+ 1
        guard sessionId == 0 else {
            onDiagnostic?("Session \(id) goes on from session \(sessionId)")
            return
        }
        sessionId = id
        let config = accept.streamConfig
        giveAck(HelloAck(
            status: .ok, acceptedVersion: Wire.version, clientNonce: 0, sessionId: id,
            heartbeatIntervalMs: accept.heartbeatIntervalMs, reportIntervalMs: accept.reportIntervalMs,
            livenessTimeoutMs: accept.livenessTimeoutMs,
            streamConfig: StreamConfig(streamEpoch: config.streamEpoch, width: config.width, height: config.height,
                                       fps: config.fps, codec: config.codec, flags: config.flags, bitrateBps: config.bitrateBps),
            hostName: accept.hostName, hostCaps: accept.hostCaps))
    }

    // MARK: - What the app hears

    /// Why there is no session, or no longer.
    private func answer(_ status: HelloStatus, reason: String = "") {
        guard !hasSession else { return sayBye(.error) }
        giveAck(HelloAck(status: status, acceptedVersion: Wire.version, clientNonce: 0, sessionId: 0, heartbeatIntervalMs: 0,
                         reportIntervalMs: 0, livenessTimeoutMs: 0, streamConfig: StreamConfig(), hostName: "", reason: reason))
    }

    private func giveAck(_ ack: HelloAck) {
        guard let hello else { return }
        var ack = ack
        ack.clientNonce = hello.clientNonce
        deliver(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(ack)))
    }

    private func sayBye(_ reason: ByeReason) {
        guard hasSession else { return }
        lastSeq &+= 1
        deliver(Wire.encodeControl(sessionId: sessionId, msgSeq: lastSeq, message: .bye(reason)))
    }

    // MARK: - The keys

    private func loadRing() -> Bool {
        guard let hostId else { return false }
        do {
            ring = try keys.load(hostId: hostId) ?? .fresh(hostId: hostId)
            return true
        } catch {
            onDiagnostic?("The PC's keys can't be read on this iPad: \(error)")
            // A new pairing replaces keys that are damaged.
            guard scan != nil || offer != nil || exchange != nil, error as? KeyStoreError == .corrupt else { return false }
            ring = .fresh(hostId: hostId)
            return true
        }
    }

    /// Changes the ring and stores it. What couldn't be stored still counts
    /// while the app runs.
    private func change(_ edit: (inout KeyRing) -> Void) {
        guard var next = ring else { return }
        edit(&next)
        ring = next
        do { try keys.save(next) } catch { onDiagnostic?("A change to the PC's keys wasn't stored on this iPad: \(error)") }
    }

    // MARK: - Time

    /// Goes on while the iPad sleeps.
    private var now: Duration { .nanoseconds(Int64(clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW))) }
    private var clockUs: UInt64 { UInt64(max(0, Date().timeIntervalSince1970 * 1_000_000)) }
}
