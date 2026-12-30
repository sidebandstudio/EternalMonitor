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
/// Any other PC is met as `KnownPCs` says, which has the whole rule for when
/// a connection may go unsealed. This class keeps it, whatever the caller asks
/// for:
///
/// - A private PC without a key for it at this address, and over Wi-Fi an
///   unknown one, is asked who it is first (`asksWho`). With a key for the PC
///   that answers it goes on as above, otherwise with the code that PC shows.
///   A private one that stays silent isn't answering, and that's all.
/// - To an older or allowed PC, to an unknown one that stayed silent, and over
///   the cable, the HELLO2 goes out and says that this iPad knows v3. A PC that
///   does too answers with an offer: it goes on as above, with a key for that
///   PC or after pairing with the offer, and in no other way. Over Wi-Fi an
///   offer counts only with the pairing from before v3 that both have. Without
///   an offer all datagrams pass as they are, once `KnownPCs` lets the session
///   open.
/// - A code goes sealed, unless the screen it was typed on said that it won't
///   (`codeIsOpen`).
///
/// What anyone could have sent never ends the wait for the PC's own answer:
/// the iPad goes on asking, and only what comes of that decides. It makes no
/// PC a private one either. An unknown PC that says that it has v3 and then
/// doesn't show it is met as an older one. An answer that doesn't carry its
/// question's number is none.
///
/// The first message to a PC can be read later by who holds the key by then;
/// everything after it can't. A move from an older pairing trusts the network
/// that once: who can change its datagrams and knows the old token could take
/// the PC's place.
///
/// Everything runs on the link's queue.
final class PrivateConnection {
    /// On, except in tests with `-privateConnection NO`: nothing in the app turns it off.
    static var isOn: Bool { UserDefaults.standard.flag(forKey: "privateConnection") }

    /// What the person decided on a screen that says so.
    enum Decision: Equatable {
        case none
        /// Pair again: with the code the PC shows, or over the cable with
        /// this PC.
        case pair(Id16?)
        /// Connect without encryption to the PC of this name.
        case openly(String)

        var pairsAgain: Bool { if case .pair = self { true } else { false } }
    }

    /// Why nothing goes on here until the person decides.
    enum Stop: Equatable {
        /// The PC takes none of this iPad's keys.
        case notRecognized(Id16?)
        /// Nobody answered the sealed way, or the PC's offer came to nothing.
        case unanswered
        /// The PC paired and then didn't know the key.
        case notPaired
        /// The keys can't be read. That isn't the same as having none.
        case unreadable
        /// A PC that this iPad doesn't know, with its name. No id: it doesn't
        /// seal its connection.
        case newPC(Id16?, String)
    }

    /// The pairing an attempt goes with: `saved` for the PC's address, unless
    /// the person just scanned another one's code. `asked` is what the attempt
    /// would go with otherwise.
    static func pairing(saved: Data?, asked: Data?, scan: Invitation?) -> Data? {
        if let scan { return PairingStore.reference(scan.hostId) }
        if let asked, PairingStore.privateHost(asked) != nil { return asked }
        if let saved, PairingStore.privateHost(saved) != nil { return saved }
        return asked ?? saved
    }

    /// What this iPad lets a PC's screen session do.
    private static let rights: DeviceRights = [.screen, .controls, .camera]
    private static let pollMs = 50
    /// How long the PC's own answer is waited for after a word that anyone
    /// could have sent. A PC that is there has been asked a few times by then.
    static let patience: Duration = .milliseconds(750)
    /// How long a PC that isn't known as a private one has to show that it is.
    static let proofWait: Duration = .seconds(1)
    private static let askAgain: Duration = .milliseconds(200)

    /// The PC, once it is known.
    private(set) var hostId: Id16?
    /// A pairing is done as far as this iPad goes: it holds a key for the PC
    /// with this name. A scanned code can't be used again.
    var onPaired: ((String) -> Void)?
    /// A new session goes on under the app's. For the PC, what the two said
    /// about the buttons begins again.
    var onRenewed: (() -> Void)?
    /// The network adapter reported by this paired computer.
    var onWake: ((Id16, WakeCard) -> Void)?
    /// A heartbeat can repeat the same report. Keep it on the link queue
    /// until a change needs the app's attention.
    private var lastWake: (host: Id16, card: WakeCard)?
    /// What the PC says about the camera, its type and body.
    var onCamera: CameraFeed.Send?
    var onDiagnostic: ((String) -> Void)?
    /// Whether to tell the PC that this app can send its microphone. That
    /// starts nothing: the PC offers to take it, and the person decides.
    var announcesMicrophone = false

    private let queue: DispatchQueue
    private let isUSB: Bool
    /// Out over the link, and in to the app.
    private let send: (Data) -> Void
    private let deliver: (Data) -> Void
    /// Whether the link takes a piece of the camera's picture now.
    private let hasRoom: () -> Bool
    private let keys: any KeyStore
    private var ring: KeyRing?
    /// A scanned code pairs first; an offer, once no key is left to try.
    private var scan: Invitation?
    /// What the pairing goes with now.
    private var invitation: Invitation?
    /// The PC's place for this iPad was taken once.
    private var hasMovedPlace = false
    /// The PC confirmed a pairing here.
    private var hasPaired = false
    private var offer: Invitation?
    private var isOfferUsed = false
    /// Finds out about the PC whose code was typed, and of a wrong code. Or
    /// has the PC show its code.
    private var exchange: CodeExchange?
    /// The app's HELLO2 it is for.
    private var codeNonce: UInt32 = 0
    /// Of the HELLO2 that `halt` answered.
    private var stoppedNonce: UInt32 = 0
    private var ringIsUnreadable = false
    private var timer: DispatchSourceTimer?
    private var stopped = false

    private var hello: Hello2?
    private var pairing: PairingClient?
    /// The key `pairing` made, once it's stored.
    private var newKey: Id16?
    private var client: Client?
    private var cycle = KeyCycle()
    /// Keys the PC won't start another session with.
    private var spent: Set<Id16> = []
    /// Goes out beside an attempt that has no answer yet: a PC without the
    /// key doesn't answer the attempt itself.
    private var question: Question?
    private struct Question {
        let devId: Id16
        let asks: ProofQuestion
        var sentAt: Duration
        /// The PC showed that it has the key.
        var isProven = false
        /// Something says that the PC doesn't have it.
        var isDoubted = false
    }
    /// Since when something says that the PC lacks a key. Anyone could have
    /// sent that.
    private var doubtedAt: Duration?
    /// Since when a PC that wasn't known as private is asked for the key this
    /// iPad has for the one it says it is.
    private var claimedAt: Duration?
    private var decision: Decision
    private let known: KnownPCs
    private let pc: KnownPCs.PC
    /// Only a sealed connection will do.
    private(set) var isPrivate: Bool
    /// The first thing to send asks who the PC is, for its code or the key
    /// this iPad has for it.
    private var asksWho: Bool
    private var timesAsked = 0
    /// An unsealed answer that waits until the PC had time to say who it is.
    private var heldAnswer: Data?
    /// The app speaks to the PC itself: there was no offer yet, or this is as
    /// good as it gets.
    private var speaksV2: Bool
    private var takesOffer: Bool
    /// Over the cable, one for each key from before v3, and the one that the
    /// PC there proved.
    private var cableQuestions: [(key: Data, asks: ProofQuestion)] = []
    private var cableKey: Data?
    /// The key from before v3 that the offer is made with.
    private var offerKey: Data?
    /// What the PC said before it heard that this iPad has the key.
    private var hasLeftAnswer = false

    /// The app's session; 0 before one.
    private var sessionId: UInt32 = 0
    /// Added to a record's counter for the number the app sees.
    private var firstSeq: UInt32 = 0
    private var lastSeq: UInt32 = 0
    /// The PC gave this iPad the right to be its camera.
    private var carriesCamera = false
    /// The microphone goes with the screen, never with buttons alone.
    private var carriesMicrophone = false
    private var micAvailableUntil: TimeInterval = 0
    /// The newest offer's record: an older one that comes late says nothing.
    private var micOffer: UInt64?
    private var micAnnouncements = 0
    private var micAnnouncedAt: Duration?

    /// `hostId`: the PC, if this iPad has a key for it or scanned its code.
    init(hostId: Id16?, scan: Invitation?, isUSB: Bool, pc: KnownPCs.PC = .init(), known: KnownPCs = .init(), decision: Decision = .none,
         keys: any KeyStore, queue: DispatchQueue, send: @escaping (Data) -> Void, deliver: @escaping (Data) -> Void,
         hasRoom: @escaping () -> Bool = { true }) {
        self.hostId = hostId
        self.isUSB = isUSB
        self.pc = pc
        self.known = known
        // The cable has no code: there the PC's offer pairs.
        let pairsAgain = decision.pairsAgain && !isUSB
        let kind = known.kind(of: pc)
        isPrivate = hostId != nil || !isUSB && (pairsAgain || kind == .isPrivate)
        self.decision = decision
        asksWho = pairsAgain || !isUSB && hostId == nil && (isPrivate || kind == .unknown && decision == .none)
        speaksV2 = hostId == nil && !asksWho
        takesOffer = speaksV2 && (decision == .none || isUSB)
        self.scan = scan
        self.keys = keys
        self.queue = queue
        self.send = send
        self.deliver = deliver
        self.hasRoom = hasRoom
    }

    deinit { timer?.cancel() }

    /// The session came of an offer: this is the PC the iPad was paired with.
    var isOffered: Bool { offer != nil }
    /// The PC takes sealed connections only, and this iPad has no key for it.
    private(set) var needsPairing = false
    /// The code wasn't looked at: the PC doesn't show one.
    private(set) var showsNoCode = false
    /// The PC wants its code and doesn't seal it, and the app has to say so.
    private(set) var codeIsOpen = false
    /// The PC whose unsealed session was turned down.
    private(set) var turnedDown: String?
    /// Set when the app hears of it, as a refusal.
    private(set) var stopReason: Stop?
    /// The PC answered at an address without a pairing, or with one from
    /// before v3, and this iPad has a key for it.
    private(set) var hadKey = false
    /// The key from before v3 that this PC showed it has: it paired with the
    /// offer made with that key. Nil when nothing showed one.
    private(set) var provenOldKey: Data?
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
            return start(hello)
        }
        guard !speaksV2 else { return send(datagram) }
        let bytes = [UInt8](datagram)
        guard let record = client?.seal(now: now, innerType: bytes[3], body: Array(bytes[ControlHeader.size...])) else { return }
        send(Data(record))
    }

    /// The way the camera's messages take to the PC, or nil if this session may
    /// not carry them.
    var cameraWay: CameraFeed.Send? {
        guard carriesCamera else { return nil }
        return { [weak self] kind, body in
            let sampled = kind == DisplayMic.pcm ? ProcessInfo.processInfo.systemUptime : 0
            self?.queue.async { [weak self] in
                guard let self else { return }
                if kind == DisplayMic.pcm {
                    let now = ProcessInfo.processInfo.systemUptime
                    guard self.carriesMicrophone, now < self.micAvailableUntil, now - sampled < 0.15, self.hasRoom() else { return }
                }
                self.sendFromCamera(kind, body)
            }
        }
    }

    private func sendFromCamera(_ kind: UInt8, _ body: Data) {
        // A lost piece is asked for again.
        let mayGetLost = kind == CameraMessage.piece || kind == CameraMessage.spare
        guard !stopped, carriesCamera, !mayGetLost || hasRoom(),
              let record = client?.seal(now: now, innerType: kind, body: [UInt8](body)) else { return }
        let datagram = Data(record)
        send(datagram)
        // A dropped Stop would leave Windows playing the rest of its queue.
        // Repeat the exact sealed record on Wi-Fi. Giving a retry a fresh
        // counter could stop a subsequent share.
        guard kind == DisplayMic.ended, !isUSB, carriesMicrophone,
              let session = client?.liveSession else { return }
        for delay in [30, 90] {
            queue.asyncAfter(deadline: .now() + .milliseconds(delay)) { [weak self] in
                guard let self, !stopped, carriesMicrophone, client?.liveSession == session else { return }
                send(datagram)
            }
        }
    }

    /// The app asks for a session, and asks again until it has an answer.
    private func start(_ hello: Hello2) {
        self.hello = hello
        if stopReason != nil {
            guard hello.clientNonce != stoppedNonce else { return }
            stopReason = nil
            doubtedAt = nil
        }
        if hello.pairingCode != 0, hello.clientNonce != codeNonce, !codeIsOpen, !isUSB { return enter(hello) }
        guard exchange == nil else { return }
        if asksWho, codeNonce == 0 { return askWho() }
        guard !speaksV2 else { return sendHello() }
        if timer == nil { startTimer() }
        if ring == nil, !loadRing() { return halt(.unreadable) }
        if let scan, pairing == nil {
            pair(scan, hello)
        } else if pairing == nil, client.map({ !$0.isConnecting && !$0.isConfirming && $0.liveSession == nil }) ?? true {
            connect()
        }
    }

    /// The HELLO2 itself. Over the cable it never has this iPad's key: the PC
    /// proves or shows its own first.
    private func sendHello() {
        guard var hello else { return }
        // Nor does one go out that was typed before the screen said so.
        if !codeIsOpen || hello.clientNonce == codeNonce { hello.pairingCode = 0 }
        if takesOffer { hello.protoMax = V3.protocolVersion }
        if isUSB {
            if cableQuestions.isEmpty, !known.oldKeys.isEmpty {
                cableQuestions = ProofQuestion.overCable(Array(known.oldKeys.keys))
                send(cableQuestions[0].asks.datagram)
            }
            hello.authToken = cableKey.map { ProofQuestion.cableWord($0, clientNonce: hello.clientNonce) } ?? Data(count: 16)
        }
        send(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(hello)))
    }

    private func askWho() {
        timesAsked += 1
        begin(code: nil)
    }

    /// Nobody showed that they have v3. The person takes the next step,
    /// if this iPad doesn't know the PC. Over the cable the PC may still offer
    /// a sealed connection.
    private func goUnsealed() {
        (asksWho, speaksV2, takesOffer) = (false, true, isUSB)
        (needsPairing, showsNoCode, hostId, ring) = (false, false, nil, nil)
        timer?.cancel()
        timer = nil
        guard let heldAnswer else { return sendHello() }
        self.heldAnswer = nil
        hearUnsealed(heldAnswer)
    }

    /// The PC's answer to the HELLO2.
    private func hearUnsealed(_ datagram: Data) {
        guard case .helloAck(let ack)? = Wire.parseControl(datagram)?.message, ack.clientNonce == hello?.clientNonce else { return }
        if isUSB, ack.status == .failed, ack.reason == "locked", waitsForLockedPC(datagram) { return }
        let isRefusal = ack.status == .unauthorized || ack.status == .rateLimited
        let takesOnlySealed = ack.status == .versionUnsupported && ack.acceptedVersion == V3.protocolVersion
        guard ack.status == .ok || isRefusal || takesOnlySealed else { return deliver(datagram) }
        let hasTyped = codeIsOpen && hello?.pairingCode != 0 && ack.clientNonce != codeNonce
        let yes = pc.isScanned || hasTyped || decision == .openly(ack.hostName)
        let shown = PairingStore.valid(ack.authToken) ? ack.authToken : nil
        let opening = known.opening(by: ack.hostName, shown: shown, to: pc, isUSB: isUSB, yes: yes)
        if !isUSB, opening == .never {
            // Whatever it is: sealed, or not at all.
            goodbye(ack)
            turnedDown = ack.hostName
            (isPrivate, asksWho, speaksV2, takesOffer) = (true, true, false, false)
            return askWho()
        }
        // It asks for a code, or says that it can do better: so it is asked
        // for that, once more if it didn't hear the first time.
        let hasV3 = takesOnlySealed || ack.hostCaps & HelloAck.hostCapV3 != 0
        let canDoBetter = isRefusal && !hasTyped || takesOnlySealed || hasV3 && pc.key == nil && !yes
        if !isUSB, canDoBetter, timesAsked < (hasV3 ? 2 : 1) {
            goodbye(ack)
            heldAnswer = isRefusal ? datagram : nil
            (asksWho, speaksV2, takesOffer) = (true, false, false)
            return askWho()
        }
        // Over Wi-Fi an older PC's own answer may still come.
        if takesOnlySealed { return isUSB ? answer(.error) : () }
        if isRefusal {
            codeIsOpen = !isUSB
        } else if opening != .goesOn {
            goodbye(ack)
            takesOffer = false
            turnedDown = ack.hostName
            return halt(opening == .never ? .unanswered : .newPC(nil, ack.hostName))
        } else {
            takesOffer = false
        }
        deliver(datagram)
    }

    /// A locked PC on the cable takes only the iPads it knows. This may be one:
    /// then it goes on with its key. The PC is asked who it is for that.
    private func waitsForLockedPC(_ answer: Data) -> Bool {
        if cableKey != nil, !hasLeftAnswer {
            // The next answer is to the HELLO2 with the word for the key.
            hasLeftAnswer = true
            return true
        }
        guard timesAsked == 0, !decision.pairsAgain else { return false }
        heldAnswer = answer
        askWho()
        return true
    }

    /// The PC hears that nobody is there.
    private func goodbye(_ ack: HelloAck) {
        guard ack.status == .ok else { return }
        send(Wire.encodeControl(sessionId: ack.sessionId, msgSeq: 2, message: .bye(.userDisconnect)))
    }

    // MARK: - From the link

    func receive(_ datagram: Data) {
        guard !stopped else { return }
        guard !speaksV2 else {
            guard datagram.count >= ControlHeader.size else { return deliver(datagram) }
            switch Self.type(of: datagram) {
            case .offer: if takesOffer { take(datagram) }
            case .helloAck: hearUnsealed(datagram)
            case .identity where isUSB && !cableQuestions.isEmpty: hearCableProof(datagram)
            default: deliver(datagram)
            }
            return
        }
        let bytes = [UInt8](datagram)
        if let exchange {
            act(exchange.handleDatagram(now: now, datagram: bytes, hasKey: { self.decision.pairsAgain || self.hasKey(for: $0) },
                                        slotId: { self.slot(on: $0) }))
        }
        if let pairing { act(pairing.handleDatagram(now: now, datagram: bytes)) }
        if let asks = question?.asks, let isProof = asks.isProof(datagram) {
            if isProof {
                question?.isProven = true
                isTheOne()
            } else {
                question?.isDoubted = true
                doubtedAt = doubtedAt ?? now
            }
            return
        }
        if let client {
            let outputs = client.handleDatagram(now: now, datagram: bytes, clockUs: clockUs)
            if client.isConfirming { isTheOne() }
            act(outputs)
        }
    }

    private static func type(of datagram: Data) -> Wire.PacketType? {
        Wire.PacketType(rawValue: datagram[datagram.startIndex + 3])
    }

    /// The PC on the cable has one of this iPad's keys. It hears so, and only
    /// one that has the key can use the offer it makes then.
    private func hearCableProof(_ datagram: Data) {
        guard cableKey == nil, takesOffer,
              let proven = cableQuestions.first(where: { $0.asks.isProof(datagram, address: nil, port: 0) }) else { return }
        cableKey = proven.key
        sendHello()
    }

    /// Nothing better came after what anyone could have said.
    private func stopWaiting() {
        guard !hasSession, stopReason == nil, exchange == nil, pairing == nil, question?.isProven != true, client?.isConfirming != true else { return }
        if let claimedAt, now - claimedAt >= Self.proofWait { return isNotTheOne() }
        guard let question, question.isDoubted, let doubtedAt, now - doubtedAt >= Self.patience else { return }
        // The key stays on this iPad: that a PC lacks it proves nothing.
        onDiagnostic?("The PC doesn't have this iPad's key")
        spent.insert(question.devId)
        client = nil
        connect()
    }

    /// The PC offers a sealed connection.
    private func take(_ datagram: Data) {
        guard let hello, case .offer(let offer)? = Wire.parseControl(datagram)?.message, offer.clientNonce == hello.clientNonce,
              let hostId = Id16([UInt8](offer.hostId)) else { return }
        // Over Wi-Fi only the PC this iPad was paired with before v3 can offer
        // one: both know that pairing's token, and pairing shows it. Over the
        // cable the person says whether they know any other PC (`store`).
        let token = isUSB ? cableKey : PairingStore.valid(hello.authToken) ? hello.authToken : nil
        guard offer.withToken == (token != nil), isUSB || offer.withToken,
              let invitation = Invitation(offerFrom: hostId, nonceR: Id16([UInt8](offer.nonce))!, secret: [UInt8](offer.secret),
                                          hostVersion: offer.hostVersion, token: token.map { [UInt8]($0) })
        else { return }
        takesOffer = false
        self.hostId = hostId
        offerKey = token
        guard loadRing() else { return halt(.unreadable) }
        self.offer = invitation
        speaksV2 = false
        if timer == nil { startTimer() }
        connect()
    }

    /// The offer, if it may pair. Anyone can name a PC this iPad was paired
    /// with: only its key shows that it is the one, or the person says so.
    private var usableOffer: Invitation? {
        ring?.wasPaired == true && decision != .pair(hostId) ? nil : offer
    }

    /// No sealed connection now. A PC that offered one gets no HELLO2 instead.
    private func fail() {
        guard offer != nil, !hasSession else { return answer(.error) }
        halt(ring?.wasPaired == true ? .notRecognized(hostId) : .unanswered)
    }

    private func startTimer() {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + .milliseconds(Self.pollMs), repeating: .milliseconds(Self.pollMs), leeway: .milliseconds(10))
        timer.setEventHandler { [weak self] in
            guard let self, !self.stopped else { return }
            if let exchange = self.exchange { self.act(exchange.poll(now: self.now)) }
            if let pairing = self.pairing { self.act(pairing.poll(now: self.now)) }
            if let client = self.client { self.act(client.poll(now: self.now, clockUs: self.clockUs)) }
            self.askForProof()
            self.stopWaiting()
            self.announceMicrophone()
        }
        self.timer = timer
        timer.resume()
    }

    /// Once a second until the PC offers to take it. A few times are enough
    /// for one that knows the message, and one that doesn't drops it.
    private func announceMicrophone() {
        guard announcesMicrophone, carriesMicrophone, hasSession, micOffer == nil, micAnnouncements < 10,
              micAnnouncedAt.map({ now - $0 >= .seconds(1) }) ?? true,
              let record = client?.seal(now: now, innerType: DisplayMic.capable, body: [DisplayMic.offerVersion]) else { return }
        micAnnouncements += 1
        micAnnouncedAt = now
        send(Data(record))
    }

    private func askForProof() {
        guard !hasSession, let question, !question.isProven, let client, client.isConnecting, !client.isConfirming,
              now - question.sentAt >= Self.askAgain else { return }
        self.question?.sentAt = now
        send(question.asks.datagram)
    }

    /// Sends what goes out in the clear, or sealed already.
    private func send(_ datagram: [UInt8]) {
        send(Data(datagram))
    }

    /// The person decides what comes next. The app hears a refusal and reads
    /// `stopReason`; it may still try again with another HELLO2.
    private func halt(_ reason: Stop) {
        stopReason = reason
        stoppedNonce = hello?.clientNonce ?? 0
        answer(.error)
    }

    // MARK: - The typed code

    /// The user typed the code on the PC's screen.
    private func enter(_ hello: Hello2) {
        codeNonce = hello.clientNonce
        showsNoCode = false
        begin(code: hello.pairingCode)
    }

    /// Asks the PC who it is, and with a code for a pairing with it.
    private func begin(code: UInt32?) {
        takesOffer = false
        offer = nil
        client = nil
        pairing = nil
        do {
            var config = CodeConfig()
            if !isPrivate { (config.askWindow, config.shareWindow) = (KnownPCs.questionWait, Self.proofWait) }
            let exchange = try CodeExchange(now: now, code: code, version: Self.version, config: config)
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
            case .found(let hostId):
                exchange = nil
                if !decision.pairsAgain, meets(hostId) { return }
                // The cable has no code: there the PC says itself what to do.
                if isUSB { return goUnsealed() }
                heldAnswer = nil
                needsPairing = !decision.pairsAgain
                answer(.unauthorized)
            case .refused(let why):
                onDiagnostic?("The PC turned the code down (\(why))")
                exchange = nil
                pairing = nil
                if why == .closed, !isPrivate { return goUnsealed() }
                switch why {
                case .wrong: answer(.unauthorized)
                case .paused: answer(.rateLimited)
                case .closed: answer(.error)
                case .notShown:
                    showsNoCode = true
                    answer(.unauthorized)
                }
            case .unanswered:
                onDiagnostic?("The PC didn't answer the sealed question")
                exchange = nil
                pairing = nil
                if ringIsUnreadable { return halt(.unreadable) }
                if isPrivate { halt(.unanswered) } else { goUnsealed() }
            }
        }
    }

    /// Whether this iPad has a key for the PC that answered, which goes on
    /// with that. The PC still has to show that it is the one.
    private func meets(_ hostId: Id16) -> Bool {
        self.hostId = hostId
        ring = nil
        cycle = KeyCycle()
        guard loadRing() else {
            halt(.unreadable)
            return true
        }
        guard ring?.keys.isEmpty == false else {
            self.hostId = nil
            ring = nil
            return false
        }
        hadKey = true
        heldAnswer = nil
        asksWho = false
        // Over the cable nobody else can say so.
        if isUSB { isPrivate = true }
        if !isPrivate { claimedAt = now }
        connect()
        return true
    }

    /// Keys that can't be read are some, too.
    private func hasKey(for hostId: Id16) -> Bool {
        do { return try keys.load(hostId: hostId)?.keys.isEmpty == false } catch { return true }
    }

    /// The PC showed that it is the one this iPad has a key for.
    private func isTheOne() {
        guard claimedAt != nil else { return }
        (claimedAt, isPrivate) = (nil, true)
    }

    /// It didn't, so that was anybody's word.
    private func isNotTheOne() {
        onDiagnostic?("The PC didn't show that it is the one it says")
        (claimedAt, question, client, hadKey) = (nil, nil, nil, false)
        spent = []
        goUnsealed()
    }

    // MARK: - Pairing

    private static var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    }

    private func pair(_ invitation: Invitation, _ hello: Hello2) {
        guard let ring else { return }
        self.invitation = invitation
        do {
            let pairing = try PairingClient(now: now, invitation: invitation, slotId: ring.slotId, version: Self.version, deviceName: hello.deviceName,
                                            rights: Self.rights, listenPort: hello.listenPort)
            self.pairing = pairing
            newKey = nil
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
                hasPaired = true
                change { $0.apply(status) }
                connect()
            case .refused(let reason):
                onDiagnostic?("The PC turned the pairing down (\(reason))")
                pairing = nil
                if let newKey { change { $0.discardRefusedPairing(newKey) } }
                if reason == PairingClient.refusedPlaceTaken, !hasMovedPlace { pairElsewhere() } else { fail() }
            case .unanswered(let stored):
                onDiagnostic?(stored ? "The PC didn't confirm the pairing: connecting to find out" : "The PC didn't answer the pairing")
                pairing = nil
                if stored {
                    connect()
                } else if offer != nil {
                    fail()
                } else if !isPrivate {
                    exchange = nil
                    goUnsealed()
                }
            }
        }
    }

    /// Somebody else's key is in this iPad's place on the PC. With another
    /// place the same code or offer pairs; nobody has to know.
    private func pairElsewhere() {
        guard let hello, let invitation else { return }
        hasMovedPlace = true
        change { $0.moveToAnotherPlace() }
        if invitation.method == .code { begin(code: hello.pairingCode) } else { pair(invitation, hello) }
    }

    /// Keeps the new key, then tells the PC so. A PC never holds a key this
    /// iPad couldn't store.
    private func store(_ key: ClientKey, hostName: String) {
        guard let pairing, var next = ring else { return }
        exchange = nil
        let replace = next.believedActive
        do {
            // By a code, or an older pairing that proves itself: the person or
            // the PC has shown that it is the one. Nothing has otherwise.
            if let hostId, invitation?.vouchesForHost == false, decision != .pair(hostId) {
                onDiagnostic?("A PC this iPad doesn't know is on the cable")
                act(pairing.couldNotStore())
                self.pairing = nil
                return halt(.newPC(hostId, hostName))
            }
            // An older key speaks for the name it was saved with, and never
            // for a private PC's. One with another name shows its code first,
            // or the person says yes to it.
            if invitation?.method == .offer, invitation?.vouchesForHost == true, decision != .pair(hostId),
               known.isPrivate([hostName]) || !isKeySaved(for: hostName) {
                onDiagnostic?("The older key was saved for another PC")
                act(pairing.couldNotStore())
                self.pairing = nil
                return halt(isUSB ? .newPC(hostId, hostName) : .notRecognized(hostId))
            }
            guard next.add(key) == .added else { throw KeyStoreError.corrupt }
            try keys.save(next)
        } catch {
            onDiagnostic?("The PC's key wasn't stored on this iPad: \(error)")
            act(pairing.couldNotStore())
            self.pairing = nil
            return halt(.unreadable)
        }
        ring = next
        newKey = key.devId
        if invitation?.method == .offer, invitation?.vouchesForHost == true { provenOldKey = offerKey }
        scan = nil
        onPaired?(hostName)
        act(pairing.stored(now: now, replace: replace))
    }

    /// Whether the key the offer was made with is the one saved for this name,
    /// or was scanned just now.
    private func isKeySaved(for name: String) -> Bool {
        offerKey.map { pc.isScanned || known.isOldKey($0, of: name) } == true
    }

    // MARK: - The session

    /// Tries the next key for this PC. With none left it wants to pair again.
    private func connect() {
        guard let ring, let hello, let hostId else { return }
        let key = cycle.nextKey(in: ring, excluding: spent)
        // What the PC showed about a key counts for its next attempt too.
        if question?.devId != key?.devId {
            question = key.map { Question(devId: $0.devId, asks: ProofQuestion(key: $0), sentAt: now - Self.askAgain) }
            doubtedAt = nil
        }
        if let usableOffer, !isOfferUsed, key == nil || cycle.completedCycles > 0 {
            isOfferUsed = true
            return pair(usableOffer, hello)
        }
        guard let key else {
            if claimedAt != nil { return isNotTheOne() }
            onDiagnostic?("This iPad has no key the PC takes")
            if hasPaired { return halt(.notPaired) }
            return usableOffer == nil ? halt(.notRecognized(hostId)) : fail()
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
                if innerType == DisplayMic.capability {
                    guard carriesMicrophone, micOffer.map({ counter > $0 }) ?? true,
                          let status = DisplayMic.availability(Data(body)) else { break }
                    micOffer = counter
                    micAvailableUntil = status.enabled ? ProcessInfo.processInfo.systemUptime + DisplayMic.lease : 0
                    onCamera?(innerType, Data(body))
                    break
                }
                if innerType == WakeCard.packetType {
                    if hasSession, let hostId, let hello, hello.featureCaps & Hello2.featureWake != 0,
                       let card = WakeCard(Data(body)), lastWake?.host != hostId || lastWake?.card != card {
                        lastWake = (hostId, card)
                        onWake?(hostId, card)
                    }
                    break
                }
                if (CameraMessage.piece...CameraMessage.spare).contains(innerType) {
                    if carriesCamera { onCamera?(innerType, Data(body)) }
                    break
                }
                let seq = firstSeq &+ UInt32(truncatingIfNeeded: counter)
                if Int32(bitPattern: seq &- lastSeq) > 0 { lastSeq = seq }
                if let datagram = EternalTransportV3.Wire.v2Datagram(innerType: innerType, body: body, sessionId: sessionId, msgSeq: seq) {
                    deliver(Data(datagram))
                }
            case .status(_, let status):
                change { $0.apply(status) }
            case .refused(_, let status):
                isTheOne()
                change { $0.apply(status) }
                tryNext = true
            case .pairAgain(let devId):
                isTheOne()
                spent.insert(devId)
                tryNext = true
            case .attemptFailed:
                tryNext = true
            case .declined(_, let declined):
                isTheOne()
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
        let hadMic = carriesMicrophone
        micAvailableUntil = 0
        (micOffer, micAnnouncements, micAnnouncedAt) = (nil, 0, nil)
        firstSeq = lastSeq &+ 1
        carriesCamera = accept.rights.contains(.camera)
        carriesMicrophone = accept.rights.isSuperset(of: [.screen, .camera])
            && (hello?.featureCaps ?? 0) & Hello2.featureOnlyDeck == 0
        guard sessionId == 0 else {
            // A renewal can change the rights without replacing the UI's
            // connection. A lost right ends recording immediately.
            if hadMic && !carriesMicrophone { onCamera?(DisplayMic.capability, DisplayMic.withdrawn) }
            onDiagnostic?("Session \(id) goes on from session \(sessionId)")
            onRenewed?()
            return
        }
        // Another PC's name needs the person: they paired this one just now,
        // or they do it next.
        let isPairedByPerson = invitation.map { $0.method != .offer } == true || decision == .pair(hostId)
        if let hostId, !isPairedByPerson, known.isAnothers(accept.hostName, than: hostId, hasKey: isKeySaved(for: accept.hostName)) {
            onDiagnostic?("The PC says it has the name of another one")
            sendFromApp(Wire.encodeControl(sessionId: id, msgSeq: 1, message: .bye(.userDisconnect)))
            client = nil
            return halt(isUSB ? .newPC(hostId, accept.hostName) : .notRecognized(hostId))
        }
        sessionId = id
        let config = accept.streamConfig
        giveAck(HelloAck(
            status: .ok, acceptedVersion: Wire.version, clientNonce: 0, sessionId: id,
            heartbeatIntervalMs: accept.heartbeatIntervalMs, reportIntervalMs: accept.reportIntervalMs,
            livenessTimeoutMs: accept.livenessTimeoutMs,
            streamConfig: StreamConfig(streamEpoch: config.streamEpoch, width: config.width, height: config.height,
                                       fps: config.fps, codec: config.codec, flags: config.flags, bitrateBps: config.bitrateBps),
            hostName: accept.hostName, hostCaps: accept.hostCaps, more: accept.more))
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
            // Pairing with a code replaces keys that are damaged.
            guard scan != nil || exchange != nil, error as? KeyStoreError == .corrupt else {
                ringIsUnreadable = true
                return false
            }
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

/// Why a session isn't sealed, as Settings says it.
enum NotPrivate {
    case olderPC
    /// Over the cable, from a PC that offered nothing.
    case notThisTime

    init(_ info: ControlChannel.SessionInfo) {
        self = info.hostCaps & HelloAck.hostCapV3 == 0 ? .olderPC : .notThisTime
    }

    func text(on kind: Computer.Kind?) -> String {
        switch self {
        case .olderPC: return L("Your PC has an older version. It becomes private once you update EternalMonitor there.", on: kind)
        case .notThisTime: return L("Your PC couldn't make it private this time. Restart EternalMonitor there, then connect again.", on: kind)
        }
    }
}
