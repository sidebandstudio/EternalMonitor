@preconcurrency import AVFoundation
import Foundation

/// AVAudioEngine's input format follows the physical route. Keep one resampler
/// for the whole tap, including any fractional samples across callbacks.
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
            // The converter can request less than one tap, even if the output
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
