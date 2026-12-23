import CryptoKit
import Foundation

// The iPad's side of the cookie a busy host asks for on message 1, after
// `proto/src/v3/cookie.rs`. The host answers a message 1 with a cookie
// reply, sealed under a key only the two of them can derive; message 1 goes
// again, the same bytes, with a MAC under that cookie at its end:
//
//     reply:       v2 control header (type 0x42) | tag u16 | 44 u16
//                  | nonce 12 | seal(cookie 16) 32
//     message 1:   ... | 0x00FF u16 | 16 u16 | HMAC(cookie, message 1)[..16]
//
// The reply's AAD is SHA-256 of the message 1 it answers, without a cookie.

enum Cookie {
    static let type: UInt8 = 0x42
    static let ext: UInt16 = 0x00FF
    static let size = 16
    static let replySize = V2.controlHeaderSize + V3.extensionHeaderSize + 12 + size + 16
    private static let sealedSize = 44
    /// How long a cookie is attached. Shorter than the host accepts it.
    static let lifetime: Duration = .seconds(110)

    /// A cookie reply as it arrives.
    struct Reply: Equatable {
        /// The handshake it answers: `V3.extSession` or a `PairMethod`'s.
        let tag: UInt16
        let nonce: [UInt8]
        /// The sealed cookie, then its tag.
        let sealed: [UInt8]

        static func parse(_ datagram: [UInt8]) throws -> Reply {
            guard datagram.count == replySize else { throw WireError.lengthMismatch }
            var reader = ByteReader(try Wire.controlBody(datagram, packetType: Cookie.type))
            guard datagram[8..<16].allSatisfy({ $0 == 0 }) else { throw WireError.invalidField("header") }
            let tag = try reader.u16()
            guard tag == V3.extSession || tag == V3.extPairQR || tag == V3.extPairOffer || tag == V3.extPairCode else { throw WireError.invalidField("extension_tag") }
            guard try reader.u16() == sealedSize else { throw WireError.lengthMismatch }
            return Reply(tag: tag, nonce: try reader.take(12), sealed: reader.rest())
        }
    }

    static func isReply(_ datagram: [UInt8]) -> Bool {
        datagram.count >= 4 && le16(datagram, 0) == V2.magic && datagram[2] == V2.version && datagram[3] == type
    }

    /// The key a session's replies are sealed under.
    static func sessionKey(_ key: ClientKey) -> SymmetricKey {
        derive(from: key.kDev, info: key.devId.bytes)
    }

    /// The key a pairing's replies are sealed under.
    static func pairingKey(psk: SecretBytes) -> SymmetricKey {
        derive(from: psk, info: Array("pair".utf8))
    }

    private static func derive(from secret: SecretBytes, info: [UInt8]) -> SymmetricKey {
        HKDF<SHA256>.deriveKey(inputKeyMaterial: secret.symmetricKey, salt: Array("EM v3 cookie".utf8),
                               info: info, outputByteCount: 32)
    }

    /// The cookie in a reply to `msg1` (without a cookie), or nil for a reply
    /// under another key or to another message 1.
    static func open(_ reply: Reply, key: SymmetricKey, msg1: [UInt8]) -> [UInt8]? {
        guard let nonce = try? ChaChaPoly.Nonce(data: reply.nonce),
              let box = try? ChaChaPoly.SealedBox(nonce: nonce, ciphertext: reply.sealed.prefix(size), tag: reply.sealed.dropFirst(size)),
              let cookie = try? ChaChaPoly.open(box, using: key, authenticating: Array(SHA256.hash(data: msg1)))
        else { return nil }
        return Array(cookie)
    }

    /// `msg1` (without a cookie) with `cookie`'s MAC at its end.
    static func attach(_ cookie: [UInt8], to msg1: [UInt8]) -> [UInt8] {
        var out = msg1
        appendLE(&out, ext)
        appendLE(&out, UInt16(size))
        out.append(contentsOf: HMAC<SHA256>.authenticationCode(for: msg1, using: SymmetricKey(data: cookie)).prefix(size))
        let bodyLength = UInt16(out.count - V2.controlHeaderSize)
        out[6] = UInt8(truncatingIfNeeded: bodyLength)
        out[7] = UInt8(truncatingIfNeeded: bodyLength >> 8)
        return out
    }
}
