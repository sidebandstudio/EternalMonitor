@preconcurrency import AVFoundation
import Foundation
import os

/// AVAudioEngine's input format follows the physical route. Keep one resampler
/// for the whole recording, including any fractional samples across callbacks.
final class MicFrames: @unchecked Sendable {
    private let converter: AVAudioConverter
    private let input: AVAudioPCMBuffer
    private let output: AVAudioPCMBuffer
    private var bytes = Data()
    private let send: (Data) -> Void

    init?(format: AVAudioFormat, send: @escaping (Data) -> Void) {
        guard format.sampleRate > 0, format.channelCount > 0,
              let mono = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 44_100,
                                       channels: 1, interleaved: false),
              let converter = AVAudioConverter(from: format, to: mono),
              let input = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1024),
              let output = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: 4096) else { return nil }
        self.converter = converter
        self.input = input
        self.output = output
        self.send = send
    }

    func take(_ buffer: AVAudioPCMBuffer) -> Bool {
        guard buffer.format == converter.inputFormat else { return false }
        var offset: AVAudioFrameCount = 0
        let stride = Int(buffer.format.streamDescription.pointee.mBytesPerFrame)
        let source = UnsafeMutableAudioBufferListPointer(buffer.mutableAudioBufferList)
        let input = self.input
        var error: NSError?
        repeat {
            output.frameLength = 0
            // The converter can request less than one input block, even if the output
            // has plenty of space. A larger input would silently lose the tail.
            let before = offset
            let status = converter.convert(to: output, error: &error) { requested, flag in
                let count = min(requested, input.frameCapacity, buffer.frameLength - offset)
                guard count > 0 else { flag.pointee = .noDataNow; return nil }
                input.frameLength = count
                let target = UnsafeMutableAudioBufferListPointer(input.mutableAudioBufferList)
                for index in source.indices {
                    guard let dst = target[index].mData, let src = source[index].mData else {
                        flag.pointee = .noDataNow
                        return nil
                    }
                    dst.copyMemory(from: src.advanced(by: Int(offset) * stride), byteCount: Int(count) * stride)
                }
                offset += count
                flag.pointee = .haveData
                return input
            }
            guard status != .error, let samples = output.int16ChannelData?[0] else { return false }
            bytes.append(contentsOf: UnsafeRawBufferPointer(start: samples, count: Int(output.frameLength) * 2))
            while bytes.count >= 882 {
                send(Data(bytes.prefix(882)))
                bytes.removeFirst(882)
            }
            if offset == buffer.frameLength && output.frameLength < output.frameCapacity { break }
            guard offset > before || output.frameLength > 0 else { return false }
        } while true
        return true
    }
}


/// The hardware callback only copies into preallocated buffers. Run the
/// resampler, packetizer and transport on one serial queue at native I/O cadence.
final class MicInput: @unchecked Sendable {
    private struct Queue {
        var head = 0
        var count = 0
        var stopped = false
    }
    private let pending = OSAllocatedUnfairLock(initialState: Queue())
    private let slots: [AVAudioPCMBuffer]
    private let stride: Int
    private let frames: MicFrames
    private let wake: DispatchSourceUserDataAdd

    init?(format: AVAudioFormat, send: @escaping (Data) -> Void) {
        guard let frames = MicFrames(format: format, send: send) else { return nil }
        self.frames = frames
        stride = Int(format.streamDescription.pointee.mBytesPerFrame)
        slots = (0..<6).compactMap { _ in AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4096) }
        guard slots.count == 6, stride > 0 else { return nil }
        wake = DispatchSource.makeUserDataAddSource(queue: DispatchQueue(label: "eternal.mic.capture",
                                                                         qos: .userInteractive))
        wake.setEventHandler { [weak self] in self?.drain() }
        wake.activate()
    }

    func receive(_ count: AVAudioFrameCount, _ list: UnsafePointer<AudioBufferList>) {
        guard count > 0, count <= 4096 else { return }
        let bytes = Int(count) * stride
        // The input pointer is borrowed synchronously and never escapes this callback.
        let accepted = pending.withLockIfAvailableUnchecked { q -> Bool in
            guard !q.stopped, q.count < slots.count else { return false }
            let slot = slots[(q.head + q.count) % slots.count]
            slot.frameLength = count
            let dst = UnsafeMutableAudioBufferListPointer(slot.mutableAudioBufferList)
            let src = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: list))
            guard src.count == dst.count else { return false }
            for i in dst.indices {
                guard src[i].mDataByteSize >= bytes, dst[i].mDataByteSize >= bytes,
                      let input = src[i].mData, let output = dst[i].mData else { return false }
                memcpy(output, input, bytes)
            }
            q.count += 1
            return true
        }
        if accepted == true { wake.add(data: 1) }
    }

    func cancel() {
        pending.withLock { $0.stopped = true }
        wake.cancel()
    }

    private func drain() {
        while let index = pending.withLock({ q -> Int? in
            guard !q.stopped, q.count > 0 else { return nil }
            return q.head
        }) {
            // The producer may not reuse this slot until conversion finishes.
            guard frames.take(slots[index]) else { cancel(); return }
            pending.withLock { q in
                q.head = (q.head + 1) % slots.count
                q.count -= 1
            }
        }
    }
}
