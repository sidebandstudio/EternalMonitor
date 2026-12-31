import Foundation
import Darwin
import Network
import os

/// One UDP socket to the host: media fragments in, control datagrams both
/// ways. Binds an EPHEMERAL local port (advertised to the host in HELLO2);
/// demuxes inbound traffic by the v2 wire prefix — media goes to the
/// `FrameAssembler`, control to the `ControlChannel`.
final class UDPReceiver: MediaLink {
    enum Backend: String {
        case bsd
        case networkFramework = "nw"

        static var configured: Backend {
            let value = ProcessInfo.processInfo.environment["EM_UDP_BACKEND"]
                .flatMap { $0.isEmpty ? nil : $0 }
                ?? UserDefaults.standard.string(forKey: "udpBackend")
            // Both paths measured 60 FPS with zero drops in the simulator's
            // 1440p burst row. Keep the established default until device tests
            // demonstrate a benefit; the buffered path remains selectable.
            return value.flatMap(Backend.init(rawValue:)) ?? .networkFramework
        }
    }

    /// The host's control/media port we connect to.
    let port: UInt16
    let datagrams = MediaDatagrams()
    var onClosed: (() -> Void)?
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?

    private var connection: NWConnection?
    /// Network.framework can report waiting again while the path changes;
    /// a connection reports it once.
    private var reportedWaiting = false
    private var pendingWrites = DispatchGroup()
    private var socketFD: Int32 = -1
    private var readSource: DispatchSourceRead?
    private var receiveBuffer = [UInt8](repeating: 0, count: 2048)
    private var repairTimer: DispatchSourceTimer?
    private let queue = DispatchQueue(label: "com.eternal.udp", qos: .userInteractive)
    private let queueKey = DispatchSpecificKey<UInt8>()
    private let backend: Backend
    private let startConnection: (NWConnection, DispatchQueue) -> Void

    init(port: UInt16, backend: Backend = .configured,
         startConnection: @escaping (NWConnection, DispatchQueue) -> Void = { $0.start(queue: $1) }) {
        self.port = port
        self.backend = backend
        self.startConnection = startConnection
        queue.setSpecific(key: queueKey, value: 1)
    }

    var controlQueue: DispatchQueue { queue }

    deinit { onQueue { stopOnQueue() } }

    private func onQueue<T>(_ operation: () -> T) -> T {
        if DispatchQueue.getSpecific(key: queueKey) != nil { return operation() }
        return queue.sync(execute: operation)
    }

    /// The actual kernel buffer, including a possible simulator clamp.
    var receiveBufferBytes: Int {
        onQueue {
            var size: Int32 = 0
            var length = socklen_t(MemoryLayout<Int32>.size)
            guard socketFD >= 0, getsockopt(socketFD, SOL_SOCKET, SO_RCVBUF, &size, &length) == 0 else { return 0 }
            return Int(size)
        }
    }

    /// Start the socket toward `host`. HELLO2 is the ControlChannel's job once
    /// `onListenerReady` reports the ephemeral local port.
    @discardableResult
    func start(host: String) -> Bool {
        guard port != 0 else {
            onError?(LinkError(.invalidConfiguration, "Invalid port \(port)"))
            return false
        }
        queue.async { [self] in
            stopOnQueue()
            switch backend {
            case .bsd: startBSD(host: host)
            case .networkFramework: startNetworkFramework(host: host)
            }
        }
        return true
    }

    private func startNetworkFramework(host: String) {
        let params = NWParameters.udp

        guard let remotePort = NWEndpoint.Port(rawValue: port) else {
            onError?(LinkError(.invalidConfiguration, "Invalid port \(port)"))
            return
        }
        let endpoint = NWEndpoint.hostPort(host: NWEndpoint.Host(host), port: remotePort)

        let connection = NWConnection(to: endpoint, using: params)
        reportedWaiting = false
        connection.stateUpdateHandler = { [weak self, weak connection] state in
            guard let self, let connection, self.connection === connection else { return }
            switch state {
            case .ready:
                let actualPort = self.localPort() ?? 0
                SupportDiagnostics.shared.record("info", "udp", "backend=Network.framework local_port=\(actualPort)")
                self.onListenerReady?(actualPort)
                guard self.connection === connection else { return }
                self.onConnectionEstablished?()
                self.startRepairTimer()
                self.receiveLoop()
            case .waiting(let error):
                guard !self.reportedWaiting else { return }
                self.reportedWaiting = true
                let path = connection.currentPath
                self.onError?(Self.waitingError(error, status: path?.status, reason: path?.unsatisfiedReason))
            case .failed(let error):
                SupportDiagnostics.shared.record("error", "udp", "Network.framework failed: \(error)")
                self.onError?(LinkError(.connectionFailed, "UDP connection failed: \(error.localizedDescription)", underlying: error))
                self.stopOnQueue()
            case .cancelled:
                break
            default:
                break
            }
        }

        self.connection = connection
        startConnection(connection, queue)
    }

    /// What a connection waiting for its path reports: Local Network
    /// denied, or a path that isn't ready. Only a path iPadOS calls
    /// unsatisfied with no usable network is `pathUnsatisfied`.
    static func waitingError(_ error: NWError, status: NWPath.Status?, reason: NWPath.UnsatisfiedReason?) -> LinkError {
        var link = LinkError(reason == .localNetworkDenied ? .localNetworkDenied : .pathUnavailable,
                             "UDP path not ready: \(error.localizedDescription)", underlying: error)
        link.pathUnsatisfied = status == .unsatisfied && reason == .notAvailable
        return link
    }

    private func startBSD(host: String) {
        var hints = addrinfo()
        hints.ai_family = AF_UNSPEC
        hints.ai_socktype = SOCK_DGRAM
        hints.ai_protocol = IPPROTO_UDP
        var addresses: UnsafeMutablePointer<addrinfo>?
        let result = getaddrinfo(host, String(port), &hints, &addresses)
        guard result == 0, let first = addresses else {
            onError?(LinkError(.resolve, "Cannot resolve \(host): \(String(cString: gai_strerror(result)))"))
            return
        }
        defer { freeaddrinfo(first) }
        var current: UnsafeMutablePointer<addrinfo>? = first
        var lastError = "No UDP address available"
        while let address = current {
            current = address.pointee.ai_next
            let info = address.pointee
            let fd = Darwin.socket(info.ai_family, SOCK_DGRAM, IPPROTO_UDP)
            guard fd >= 0 else { lastError = String(cString: strerror(errno)); continue }
            let flags = fcntl(fd, F_GETFL)
            guard flags >= 0, fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 else {
                lastError = String(cString: strerror(errno))
                Darwin.close(fd)
                continue
            }
            // Some simulator kernels cap this below the device allowance.
            for requested in [4, 2, 1].map({ Int32($0 * 1024 * 1024) }) {
                var size = requested
                if setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &size, socklen_t(MemoryLayout<Int32>.size)) == 0 { break }
            }
            var tos: Int32 = 0xB8
            let level = info.ai_family == AF_INET6 ? IPPROTO_IPV6 : IPPROTO_IP
            let option = info.ai_family == AF_INET6 ? IPV6_TCLASS : IP_TOS
            _ = setsockopt(fd, level, option, &tos, socklen_t(MemoryLayout<Int32>.size))
            var local = sockaddr_storage()
            local.ss_len = UInt8(info.ai_family == AF_INET6 ? MemoryLayout<sockaddr_in6>.size : MemoryLayout<sockaddr_in>.size)
            local.ss_family = sa_family_t(info.ai_family)
            let bindSize = socklen_t(local.ss_len)
            let bound = withUnsafePointer(to: &local) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.bind(fd, $0, bindSize) }
            }
            guard bound == 0, Darwin.connect(fd, info.ai_addr, info.ai_addrlen) == 0 else {
                lastError = String(cString: strerror(errno))
                Darwin.close(fd)
                continue
            }
            socketFD = fd
            let source = DispatchSource.makeReadSource(fileDescriptor: fd, queue: queue)
            source.setEventHandler { [weak self] in self?.drainSocket(fd) }
            // Closing only after cancellation prevents a pending read handler
            // from accessing a descriptor the OS has already reused.
            source.setCancelHandler { Darwin.close(fd) }
            readSource = source
            source.resume()
            let actualPort = localPort() ?? 0
            SupportDiagnostics.shared.record("info", "udp", "backend=bsd address_family=\(info.ai_family) local_port=\(actualPort) SO_RCVBUF=\(receiveBufferBytes)")
            onListenerReady?(actualPort)
            onConnectionEstablished?()
            startRepairTimer()
            return
        }
        onError?(LinkError(.connectionFailed, "UDP socket failed: \(lastError)"))
    }

    /// Send one datagram to the host (control plane). Safe from any thread.
    func send(_ data: Data) {
        let write: () -> Void = { [self] in
            if socketFD >= 0 {
                data.withUnsafeBytes { bytes in
                    _ = Darwin.send(socketFD, bytes.baseAddress, bytes.count, 0)
                }
            } else if let connection {
                let writes = pendingWrites
                writes.enter()
                connection.send(content: data, completion: .contentProcessed { _ in writes.leave() })
            }
        }
        if DispatchQueue.getSpecific(key: queueKey) != nil { write() }
        else { queue.async(execute: write) }
    }

    /// The ephemeral local port the OS assigned to this connection's socket.
    func localPort() -> UInt16? {
        onQueue {
            if socketFD >= 0 {
                var address = sockaddr_storage()
                var size = socklen_t(MemoryLayout<sockaddr_storage>.size)
                return withUnsafeMutablePointer(to: &address) { pointer in
                    pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { raw in
                        guard getsockname(socketFD, raw, &size) == 0 else { return nil }
                        if raw.pointee.sa_family == sa_family_t(AF_INET6) {
                            return pointer.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) { UInt16(bigEndian: $0.pointee.sin6_port) }
                        }
                        return pointer.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { UInt16(bigEndian: $0.pointee.sin_port) }
                    }
                }
            }
            guard case .hostPort(_, let port)? = connection?.currentPath?.localEndpoint else { return nil }
            return port.rawValue
        }
    }

    func stop() {
        onQueue { stopOnQueue(flush: true) }
    }

    private func stopOnQueue(flush: Bool = false) {
        repairTimer?.setEventHandler {}
        repairTimer?.cancel()
        repairTimer = nil
        readSource?.setEventHandler {}
        readSource?.cancel()
        readSource = nil
        socketFD = -1
        // Break the handler → connection reference before cancel so each
        // connect/disconnect cycle can actually deallocate the NWConnection.
        if let closing = connection {
            closing.stateUpdateHandler = nil
            // send() queues Network.framework work even on our serial queue.
            // Wait for queued writes (including BYE) before cancellation. Keep
            // a bounded fallback for a failed/unready peer; never block the UI.
            if flush {
                pendingWrites.notify(queue: queue) { closing.cancel() }
                queue.asyncAfter(deadline: .now() + .milliseconds(250)) { closing.cancel() }
            } else {
                closing.cancel()
            }
        }
        connection = nil
        pendingWrites = DispatchGroup()
        datagrams.reset()
    }

    // MARK: - Receive loop

    private func drainSocket(_ fd: Int32) {
        while socketFD == fd {
            let count = receiveBuffer.withUnsafeMutableBytes {
                recvfrom(fd, $0.baseAddress, $0.count, 0, nil, nil)
            }
            if count < 0 {
                if errno == EINTR { continue }
                if errno != EAGAIN && errno != EWOULDBLOCK && errno != ECONNREFUSED {
                    onError?(LinkError(.receive, "UDP receive error: \(String(cString: strerror(errno)))",
                        underlying: POSIXErrorCode(rawValue: errno).map { POSIXError($0) }))
                }
                return
            }
            guard count <= Wire.maxDatagramSize else {
                onDatagramIgnored?("Dropped oversized datagram")
                continue
            }
            datagrams.handle(Data(receiveBuffer.prefix(count)))
        }
    }

    private func startRepairTimer() {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: .milliseconds(1), leeway: .microseconds(250))
        timer.setEventHandler { [weak self] in self?.assembler?.tick() }
        repairTimer?.cancel()
        repairTimer = timer
        timer.resume()
    }

    private func receiveLoop() {
        guard let connection else { return }
        connection.receiveMessage { [weak self, weak connection] content, _, _, error in
            guard let self, let connection, self.connection === connection else { return }

            if let error {
                SupportDiagnostics.shared.record("error", "udp", "Network.framework receive: \(error)")
                // A transient error (ICMP port-unreachable while the host
                // restarts its pipeline, a path blip) must not silently kill
                // reception forever — re-arm after a short delay as long as the
                // connection object is still live.
                self.onError?(LinkError(.receive, "UDP receive error: \(error.localizedDescription)", underlying: error))
                if self.connection != nil {
                    self.queue.asyncAfter(deadline: .now() + .milliseconds(100)) { [weak self, weak connection] in
                        guard let self, let connection, self.connection === connection else { return }
                        self.receiveLoop()
                    }
                }
                return
            }

            if let data = content {
                self.datagrams.handle(data)
            }

            // Continue receiving
            self.receiveLoop()
        }
    }

}
