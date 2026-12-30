import Darwin
import Foundation
import Network
@testable import EternalMonitor

/// A fake PC on a loopback UDP socket: accepts the HELLO2, then collects
/// whatever the iPad sends until it goes quiet.
final class FakeUDPHost: @unchecked Sendable {
    let fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
    private(set) var port: UInt16 = 0
    /// The iPad whose HELLO2 was answered last.
    private var client: (address: sockaddr_storage, length: socklen_t)?
    /// HELLO2 nonces already answered, so a late copy of one isn't taken
    /// for the iPad's next attempt.
    private var answered = Set<UInt32>()
    /// The nonce of the HELLO2 answered last.
    private(set) var lastNonce: UInt32 = 0
    /// The HELLO2 answered last, and its size in bytes.
    private(set) var lastHello: Hello2?
    private(set) var lastHelloSize = 0
    /// The pairing token the HELLO2 answered last carried.
    private(set) var lastAuthToken = Data()
    /// When the HELLO2 answered last arrived, by the kernel's receive
    /// time: how fast this fake read it doesn't move it. Nil if the kernel
    /// gave none.
    private(set) var lastHelloArrival: Date?
    /// When the datagram read last arrived, by the kernel's receive time.
    private var arrival: Date?
    /// A HELLO2 came before the identify request was answered. A late copy
    /// of one already answered doesn't count.
    private(set) var helloBeforeIdentify = false

    /// The first network connection of a process can take over 6 s in an
    /// older iOS simulator on a slow computer, every later one far less than
    /// 1 s. So it is opened before the time of a test runs.
    private static let firstConnection: Void = {
        let ready = DispatchSemaphore(value: 0)
        let connection = NWConnection(host: "127.0.0.1", port: 9, using: .udp)
        connection.stateUpdateHandler = { if case .ready = $0 { ready.signal() } }
        connection.start(queue: DispatchQueue(label: "first connection"))
        _ = ready.wait(timeout: .now() + 60)
        connection.cancel()
    }()

    init() {
        _ = Self.firstConnection
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        var size = socklen_t(MemoryLayout<sockaddr_in>.size)
        let bindSize = size
        port = withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                _ = Darwin.bind(fd, $0, bindSize)
                _ = getsockname(fd, $0, &size)
            }
            return UInt16(bigEndian: pointer.pointee.sin_port)
        }
        var timeout = timeval(tv_sec: 0, tv_usec: 300_000)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var on: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_TIMESTAMP, &on, socklen_t(MemoryLayout<Int32>.size))
    }

    deinit { Darwin.close(fd) }

    private func receive() -> (Data, sockaddr_storage, socklen_t)? {
        var buffer = [UInt8](repeating: 0, count: 2048)
        var control = [UInt8](repeating: 0, count: 64)
        var from = sockaddr_storage()
        var length = socklen_t(MemoryLayout<sockaddr_storage>.size)
        var controlLength = 0
        let count = buffer.withUnsafeMutableBytes { bytes in
            control.withUnsafeMutableBytes { controlBytes in
                withUnsafeMutablePointer(to: &from) { name in
                    var vector = iovec(iov_base: bytes.baseAddress, iov_len: bytes.count)
                    return withUnsafeMutablePointer(to: &vector) { vectors in
                        var message = msghdr(
                            msg_name: UnsafeMutableRawPointer(name), msg_namelen: length,
                            msg_iov: vectors, msg_iovlen: 1,
                            msg_control: controlBytes.baseAddress, msg_controllen: socklen_t(controlBytes.count),
                            msg_flags: 0)
                        let count = recvmsg(fd, &message, 0)
                        length = message.msg_namelen
                        controlLength = Int(message.msg_controllen)
                        return count
                    }
                }
            }
        }
        guard count > 0 else { return nil }
        arrival = Self.kernelTimestamp(control.prefix(controlLength))
        return (Data(buffer.prefix(count)), from, length)
    }

    /// The SCM_TIMESTAMP in a datagram's control messages. Darwin aligns
    /// each message and its data to 4 bytes after a 12-byte header.
    private static func kernelTimestamp(_ control: ArraySlice<UInt8>) -> Date? {
        let bytes = Array(control)
        var offset = 0
        while offset + 12 <= bytes.count {
            let (length, level, type) = bytes.withUnsafeBytes {
                ($0.loadUnaligned(fromByteOffset: offset, as: UInt32.self),
                 $0.loadUnaligned(fromByteOffset: offset + 4, as: Int32.self),
                 $0.loadUnaligned(fromByteOffset: offset + 8, as: Int32.self))
            }
            guard length >= 12 else { return nil }
            if level == SOL_SOCKET, type == SCM_TIMESTAMP,
               offset + 12 + MemoryLayout<timeval>.size <= bytes.count {
                let time = bytes.withUnsafeBytes {
                    $0.loadUnaligned(fromByteOffset: offset + 12, as: timeval.self)
                }
                return Date(timeIntervalSince1970: TimeInterval(time.tv_sec) + TimeInterval(time.tv_usec) / 1_000_000)
            }
            offset += (Int(length) + 3) & ~3
        }
        return nil
    }

    /// Answers the next HELLO2 attempt, with session 41 unless `status`
    /// refuses it. False after thirty quiet seconds, a backstop that a
    /// loaded machine's slow start does not reach. An attempt told the PC
    /// isn't streaming keeps its nonce and can be answered again.
    func acceptSession(status: HelloStatus = .ok, acceptedVersion: UInt8 = 2, hostCaps: UInt16 = 0,
                       hostName: String = "Test PC", authToken: Data = Data(17...32), reason: String = "", more: UInt32 = 0) -> Bool {
        for _ in 0..<100 {
            guard let (data, from, length) = receive() else { continue }
            guard case .hello2(let hello) = Wire.parseControl(data)?.message,
                  !answered.contains(hello.clientNonce) else { continue }
            if !status.pcNotStreaming { answered.insert(hello.clientNonce) }
            client = (from, length)
            lastNonce = hello.clientNonce
            lastHello = hello
            lastHelloSize = data.count
            lastAuthToken = hello.authToken
            lastHelloArrival = arrival
            send(Self.ack(nonce: hello.clientNonce, status: status, acceptedVersion: acceptedVersion,
                          hostName: hostName, authToken: authToken, hostCaps: hostCaps, reason: reason, more: more))
            return true
        }
        return false
    }

    /// The HELLO_ACK for the attempt with `nonce` from the PC `hostName`
    /// with pairing token `authToken`: session 41, unless `status` refuses it.
    static func ack(nonce: UInt32, status: HelloStatus = .ok, acceptedVersion: UInt8 = 2,
                    hostName: String = "Test PC", authToken: Data = Data(17...32), hostCaps: UInt16 = 0,
                    reason: String = "", more: UInt32 = 0) -> Data {
        Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: status, acceptedVersion: acceptedVersion, clientNonce: nonce, sessionId: status == .ok ? 41 : 0,
            heartbeatIntervalMs: 1000, reportIntervalMs: 500, livenessTimeoutMs: 3000,
            streamConfig: StreamConfig(), hostName: hostName, authToken: authToken, hostCaps: hostCaps,
            reason: reason, more: more)))
    }

    private func send(_ datagram: Data) {
        if let client { send(datagram, to: client) }
    }

    private func send(_ datagram: Data, to client: (address: sockaddr_storage, length: socklen_t)) {
        var (to, length) = client
        _ = datagram.withUnsafeBytes { bytes in
            withUnsafePointer(to: &to) { pointer in
                pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    sendto(fd, bytes.baseAddress, bytes.count, 0, $0, length)
                }
            }
        }
    }

    /// A HELLO_ACK for `nonce`, sent again late, as Wi-Fi can reorder it.
    func sendAck(nonce: UInt32, status: HelloStatus) {
        send(Self.ack(nonce: nonce, status: status))
    }

    /// Answers the next identify request as the PC holding `token` would,
    /// receiving at this fake's port on `addresses` (loopback unless given),
    /// or with `proof` instead. False after thirty quiet seconds. The question
    /// has a socket of its own, so a session goes on as it was.
    func answerIdentify(token: Data, proof: Data? = nil, addresses: [Data] = [Data([127, 0, 0, 1])],
                        sign: ((Data) -> Data)? = nil) -> Bool {
        for _ in 0..<100 {
            guard let (data, from, length) = receive() else { continue }
            let message = Wire.parseControl(data)?.message
            if case .hello2(let hello)? = message, !answered.contains(hello.clientNonce) { helloBeforeIdentify = true }
            guard case .identify(let request)? = message else { continue }
            let signed = sign?(WireIdentity.message(nonce: request.nonce, port: port, addresses: addresses))
            send(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: request.nonce, port: port, addresses: addresses,
                proof: signed ?? proof ?? MovedPC.proof(token: token, nonce: request.nonce, port: port, addresses: addresses)))),
                to: (from, length))
            return true
        }
        return false
    }

    /// Answers the next question who the PC is, as one with private
    /// connections would. False after thirty quiet seconds.
    func answerWho() -> Bool {
        for _ in 0..<100 {
            guard let (data, from, length) = receive() else { continue }
            guard data.count >= 33, data[3] == 0x43 else { continue }
            var body: [UInt8] = [1]
            body += data[17..<33]
            body += [UInt8](repeating: 0xB0, count: 16) + [UInt8](repeating: 0xC0, count: 16)
            body += [5] + Array("0.4.0".utf8)
            let header: [UInt8] = [0x45, 0x4D, 2, 0x44, 0, 0, UInt8(body.count), 0] + [UInt8](repeating: 0, count: 8)
            send(Data(header + body), to: (from, length))
            return true
        }
        return false
    }

    /// Hands the next identify request to `pc` and gives the iPad whatever
    /// `pc` answers, from this fake's port. False after thirty quiet seconds.
    func forwardIdentify(to pc: FakeUDPHost) -> Bool {
        var target = sockaddr_in()
        target.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        target.sin_family = sa_family_t(AF_INET)
        target.sin_addr.s_addr = inet_addr("127.0.0.1")
        target.sin_port = pc.port.bigEndian
        for _ in 0..<100 {
            guard let (data, from, length) = receive() else { continue }
            let message = Wire.parseControl(data)?.message
            if case .hello2(let hello)? = message, !answered.contains(hello.clientNonce) { helloBeforeIdentify = true }
            if case .identity? = message, client != nil {
                send(data)
                return true
            }
            guard case .identify? = message else { continue }
            client = (from, length)
            _ = data.withUnsafeBytes { bytes in
                withUnsafePointer(to: &target) { pointer in
                    pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        sendto(fd, bytes.baseAddress, bytes.count, 0, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
                    }
                }
            }
        }
        return false
    }

    /// The control messages received within `seconds`, by type.
    func received(within seconds: Double) -> [Wire.PacketType] {
        receivedMessages(within: seconds).map(\.packetType)
    }

    func receivedMessages(within seconds: Double) -> [ControlMessage] {
        var messages: [ControlMessage] = []
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            guard let (data, _, _) = receive(), let (_, message) = Wire.parseControl(data) else { continue }
            messages.append(message)
        }
        return messages
    }

    /// Ends session 41 from the PC's side.
    func sendBye(_ reason: ByeReason) {
        send(Wire.encodeControl(sessionId: 41, msgSeq: 2, message: .bye(reason)))
    }

    /// A session 41 heartbeat, as the PC sends one each second, counting
    /// `framesSent` video frames when it is given.
    func sendHeartbeat(notice: UInt8 = Heartbeat.noticeNone, framesSent: UInt32? = nil, hostCaps: UInt16? = nil, more: UInt32 = 0,
                       config: StreamConfig = .init()) {
        send(Wire.encodeControl(sessionId: 41, msgSeq: 3, message: .heartbeat(
            Heartbeat(hostTimeUs: 0, streamConfig: config, notice: notice, framesSent: framesSent, hostCaps: hostCaps, more: more))))
    }

    /// How this PC says its screen is, as message `seq` of the session.
    func sendScreen(_ state: ScreenState, seq: UInt32) {
        send(Wire.encodeControl(sessionId: 41, msgSeq: seq, message: .screenState(state)))
    }

    /// The wishes in the next message that carries any, or none after
    /// `seconds`.
    func wishes(within seconds: Double = 5) -> [Wish] {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            guard let (data, _, _) = receive() else { continue }
            if case .screenAsk(let ask)? = Wire.parseControl(data)?.message { return ask.wishes }
        }
        return []
    }

    /// Asks to change this device's settings, as message `seq`.
    func sendDeviceAsk(_ wishes: [DeviceWish], seq: UInt32) {
        send(Wire.encodeControl(sessionId: 41, msgSeq: seq, message: .deviceAsk(DeviceAsk(wishes: wishes))))
    }

    /// The first word about the device's settings that `is` true of, or none.
    func deviceState(within seconds: Double = 5, where is: (DeviceState) -> Bool = { _ in true }) -> DeviceState? {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            guard let (data, _, _) = receive() else { continue }
            if case .deviceState(let state)? = Wire.parseControl(data)?.message, `is`(state) { return state }
        }
        return nil
    }

    /// The 64x64 H.264 keyframe fixture.
    static func keyframe() throws -> Data {
        guard let url = Bundle(for: FakeUDPHost.self).url(forResource: "single_idr_64x64", withExtension: "h264",
                                                          subdirectory: "Fixtures") else { throw CocoaError(.fileNoSuchFile) }
        return try Data(contentsOf: url)
    }

    /// Streams `frame` to the accepted iPad as the session's first keyframe.
    func sendKeyframe(_ frame: Data) {
        sendFrame(frame, seq: 1, isKeyframe: true)
    }

    /// Streams `frame` as the session's first keyframe, and once more each
    /// time the iPad asks for one, as a PC does: a slow computer can lose the
    /// first. Until `done`; what the iPad says meanwhile is read.
    func sendKeyframe(_ frame: Data, until done: () -> Bool) {
        var seq: UInt32 = 1
        sendFrame(frame, seq: seq, isKeyframe: true)
        while !done() {
            guard let (data, _, _) = receive(), case .keyframeRequest? = Wire.parseControl(data)?.message else { continue }
            seq += 1
            sendFrame(frame, seq: seq, isKeyframe: true)
        }
    }

    /// Streams one access unit as frame `seq` of epoch 1.
    func sendLateRepair(of frame: Data, seq: UInt32) {
        var datagram = Self.datagrams(of: frame, seq: seq, isKeyframe: true)[0]
        datagram[4] |= MediaHeader.retransmitFlag
        send(datagram)
    }

    func sendFrame(_ frame: Data, seq: UInt32, isKeyframe: Bool) {
        Self.datagrams(of: frame, seq: seq, isKeyframe: isKeyframe).forEach(send)
    }

    static func datagrams(of frame: Data, seq: UInt32, isKeyframe: Bool, size: Int = MediaHeader.maxPayload) -> [Data] {
        let count = (frame.count + size - 1) / size
        return (0..<count).map { index in
            let payload = Data(frame[(frame.startIndex + index * size)..<min(frame.endIndex, frame.startIndex + (index + 1) * size)])
            return MediaHeader(sessionId: 41, streamEpoch: 1, frameSeq: seq, fragIndex: UInt16(index),
                fragCount: UInt16(count), isKeyframe: isKeyframe, captureTimestampUs: UInt64(seq) * 16_667,
                payloadLen: UInt16(payload.count)).encode(payload: payload)
        }
    }

    func sendKeyframeMissingLastPiece(_ frame: Data, seq: UInt32) {
        Self.datagrams(of: frame, seq: seq, isKeyframe: true, size: 600).dropLast().forEach(send)
    }

    /// Frame `seq` as the first of two fragments, whose second never comes:
    /// a frame the reassembler gives up on.
    func sendFirstFragment(_ frame: Data, seq: UInt32) {
        send(MediaHeader(sessionId: 41, streamEpoch: 1, frameSeq: seq, fragIndex: 0, fragCount: 2, isKeyframe: false,
            captureTimestampUs: UInt64(seq) * 16_667, payloadLen: UInt16(frame.count)).encode(payload: frame))
    }

    /// The reasons of the keyframe requests received within `seconds`, or
    /// of the first `count`.
    func keyframeRequests(within seconds: Double, count: Int = .max) -> [KeyframeReason] {
        timedKeyframeRequests(within: seconds, count: count).map(\.reason)
    }

    /// The reasons of the keyframe requests received within `seconds`, up to
    /// and including the first for which `last` is true.
    func keyframeRequests(within seconds: Double, until last: (KeyframeReason) -> Bool) -> [KeyframeReason] {
        var reasons: [KeyframeReason] = []
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline, !(reasons.last.map(last) ?? false) {
            guard let (data, _, _) = receive() else { continue }
            if case .keyframeRequest(let request) = Wire.parseControl(data)?.message { reasons.append(request.reason) }
        }
        return reasons
    }

    /// The keyframe requests received within `seconds`, with when each came,
    /// or the first `count` of them as soon as they have come.
    func timedKeyframeRequests(within seconds: Double, count: Int = .max) -> [(reason: KeyframeReason, at: Date)] {
        var requests: [(reason: KeyframeReason, at: Date)] = []
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline, requests.count < count {
            guard let (data, _, _) = receive() else { continue }
            if case .keyframeRequest(let request) = Wire.parseControl(data)?.message { requests.append((request.reason, Date())) }
        }
        return requests
    }

    /// What `servePath` saw the iPad do.
    struct PathRun {
        /// The media datagram sizes the iPad asked for, in turn.
        var sizesAsked: [UInt16] = []
        /// Keyframe requests that asked for no size.
        var plainKeyframeRequests = 0
        var identifyAnswers = 0
    }

    /// Plays a PC whose media reaches the iPad only in datagrams of at most
    /// `limit` bytes (0: none at all), as over a path that drops larger ones.
    /// Accepts the next HELLO2 with `hostCaps`, then until `stop` says so,
    /// about every 100 ms, sends a heartbeat (counting the frames sent when
    /// `countFrames`) and `frame` as the next keyframe, cut at the size the
    /// iPad asked for. Answers identify requests as the PC holding `token`
    /// receiving on `addresses`, to whichever socket asks.
    /// Takes the next HELLO2 as a new client's, as a PC does for the iPad's
    /// next session.
    func forgetClient() {
        client = nil
    }

    func servePath(limit: Int, frame: Data, hostCaps: UInt16, countFrames: Bool = true, token: Data = Data(17...32),
                   addresses: [Data] = [Data([127, 0, 0, 1])], until stop: () -> Bool) -> PathRun {
        var run = PathRun()
        var size = Wire.maxDatagramSize
        var framesSent: UInt32 = 0
        var lastSent = Date.distantPast
        let deadline = Date().addingTimeInterval(60)
        while !stop(), Date() < deadline {
            if let (data, from, length) = receive() {
                switch Wire.parseControl(data)?.message {
                case .hello2(let hello)? where client == nil:
                    client = (from, length)
                    lastNonce = hello.clientNonce
                    send(Self.ack(nonce: hello.clientNonce, authToken: token, hostCaps: hostCaps))
                case .keyframeRequest(let request)?:
                    if request.maxMediaDgram == 0 {
                        run.plainKeyframeRequests += 1
                    } else {
                        run.sizesAsked.append(request.maxMediaDgram)
                        size = min(size, Int(request.maxMediaDgram))
                    }
                case .identify(let request)?:
                    run.identifyAnswers += 1
                    let answer = Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                        nonce: request.nonce, port: port, addresses: addresses,
                        proof: MovedPC.proof(token: token, nonce: request.nonce, port: port, addresses: addresses))))
                    var to = from
                    _ = answer.withUnsafeBytes { bytes in
                        withUnsafePointer(to: &to) { pointer in
                            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                                sendto(fd, bytes.baseAddress, bytes.count, 0, $0, length)
                            }
                        }
                    }
                default:
                    break
                }
            }
            guard client != nil, Date().timeIntervalSince(lastSent) >= 0.1 else { continue }
            lastSent = Date()
            framesSent += 1
            let payload = size - MediaHeader.size
            let count = (frame.count + payload - 1) / payload
            for index in 0..<count {
                let part = Data(frame[(frame.startIndex + index * payload)..<min(frame.endIndex, frame.startIndex + (index + 1) * payload)])
                let datagram = MediaHeader(sessionId: 41, streamEpoch: 1, frameSeq: framesSent, fragIndex: UInt16(index),
                    fragCount: UInt16(count), isKeyframe: true, captureTimestampUs: UInt64(framesSent) * 16_667,
                    payloadLen: UInt16(part.count)).encode(payload: part)
                if datagram.count <= limit { send(datagram) }
            }
            send(Wire.encodeControl(sessionId: 41, msgSeq: 3 + framesSent, message: .heartbeat(
                Heartbeat(hostTimeUs: 0, streamConfig: StreamConfig(), framesSent: countFrames ? framesSent : nil))))
        }
        return run
    }

    /// The BYE reasons received until the iPad has been quiet for 300 ms.
    /// Unanswered HELLO2 attempts (distinct client nonces) received within
    /// `seconds`.
    func helloAttempts(within seconds: Double) -> Int {
        var nonces = Set<UInt32>()
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            guard let (data, _, _) = receive() else { continue }
            if case .hello2(let hello) = Wire.parseControl(data)?.message, !answered.contains(hello.clientNonce) {
                nonces.insert(hello.clientNonce)
            }
        }
        return nonces.count
    }

    func goodbyes() -> [ByeReason] {
        var reasons: [ByeReason] = []
        while let (data, _, _) = receive() {
            if case .bye(let reason) = Wire.parseControl(data)?.message { reasons.append(reason) }
        }
        return reasons
    }
}

