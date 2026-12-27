import CoreMedia
import VideoToolbox

/// The camera's pictures as H.264, made by the device's video hardware. For
/// one size of picture; every call comes from one queue.
final class CameraEncoder {
    struct Picture {
        /// With start codes, and with its parameter sets when it is whole.
        var data: Data
        /// It stands alone.
        var isWhole: Bool
        var time: CMTime
    }

    let size: CMVideoDimensions
    private let session: VTCompressionSession
    private let onPicture: (Picture) -> Void
    private var rate = 0
    private var wholeNext = true

    /// `onPicture` is called on a thread of the encoder's. Nil when this
    /// device can't encode the size.
    init?(size: CMVideoDimensions, onPicture: @escaping (Picture) -> Void) {
        // Made for calls: no picture waits for the next, and the rate holds.
        // Not every device has it, and the simulator doesn't.
        let forCalls = [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary
        var session: VTCompressionSession?
        for specification in [forCalls, nil] where session == nil {
            VTCompressionSessionCreate(allocator: nil, width: size.width, height: size.height,
                                       codecType: kCMVideoCodecType_H264, encoderSpecification: specification,
                                       imageBufferAttributes: nil, compressedDataAllocator: nil,
                                       outputCallback: nil, refcon: nil, compressionSessionOut: &session)
        }
        guard let session else { return nil }
        (self.size, self.session, self.onPicture) = (size, session, onPicture)
        set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
        set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel)
        set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
        set(kVTCompressionPropertyKey_ExpectedFrameRate, CameraFeed.framesPerSecond as CFNumber)
        // A whole picture is large. The PC asks for one when it needs it.
        set(kVTCompressionPropertyKey_MaxKeyFrameInterval, 100_000 as CFNumber)
        VTCompressionSessionPrepareToEncodeFrames(session)
    }

    deinit { VTCompressionSessionInvalidate(session) }

    private func set(_ key: CFString, _ value: CFTypeRef) {
        VTSessionSetProperty(session, key: key, value: value)
    }

    /// The next picture stands alone.
    func makeWhole() { wholeNext = true }

    func encode(_ picture: CVPixelBuffer, at time: CMTime, bitsPerSecond: Int) {
        if bitsPerSecond != rate {
            rate = bitsPerSecond
            set(kVTCompressionPropertyKey_AverageBitRate, rate as CFNumber)
        }
        let options = wholeNext ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        wholeNext = false
        VTCompressionSessionEncodeFrame(session, imageBuffer: picture, presentationTimeStamp: time,
                                        duration: .invalid, frameProperties: options,
                                        infoFlagsOut: nil) { [onPicture] status, _, sample in
            guard status == noErr, let sample, let picture = Self.picture(in: sample) else { return }
            onPicture(picture)
        }
    }

    /// Waits until every picture given is out.
    func finish() {
        VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
    }

    /// The encoder puts each part's length before it. The PC reads start codes.
    private static func picture(in sample: CMSampleBuffer) -> Picture? {
        guard let block = CMSampleBufferGetDataBuffer(sample),
              let format = CMSampleBufferGetFormatDescription(sample),
              let bytes = try? block.dataBytes() else { return nil }
        let startCode = Data([0, 0, 0, 1])
        var data = Data(capacity: bytes.count + 64)

        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]]
        let isWhole = attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool != true
        var count = 0, lengthSize: Int32 = 0
        guard CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            format, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil,
            parameterSetCountOut: &count, nalUnitHeaderLengthOut: &lengthSize) == noErr, lengthSize == 4 else { return nil }
        if isWhole {
            for index in 0..<count {
                var start: UnsafePointer<UInt8>?, size = 0
                guard CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, parameterSetIndex: index, parameterSetPointerOut: &start, parameterSetSizeOut: &size,
                    parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil) == noErr, let start else { return nil }
                data.append(startCode)
                data.append(start, count: size)
            }
        }

        var rest = bytes[...]
        while rest.count > 4 {
            let length = rest.prefix(4).reduce(0) { $0 << 8 | Int($1) }
            rest = rest.dropFirst(4)
            guard length > 0, length <= rest.count else { return nil }
            data.append(startCode)
            data.append(rest.prefix(length))
            rest = rest.dropFirst(length)
        }
        return Picture(data: data, isWhole: isWhole, time: CMSampleBufferGetPresentationTimeStamp(sample))
    }
}
