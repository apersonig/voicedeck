package app.voicedeck.mobile

import kotlin.math.PI
import kotlin.math.cos

/**
 * Decoder for the PC's pairing sound. Must stay identical to desktop/core/src/modem.rs:
 * 16 tones (one per symbol, 40 ms), a 20 ms gap, 4 bits per symbol, header + length +
 * payload + CRC-16. Pure Kotlin (no Android classes) so it can be tested on a laptop.
 */
object Modem {
    private val TONES = floatArrayOf(
        700f, 890f, 1080f, 1270f, 1460f, 1650f, 1840f, 2030f,
        2220f, 2410f, 2600f, 2790f, 2980f, 3170f, 3360f, 3550f,
    )
    private const val TONE_MS = 40
    private const val GAP_MS = 20
    private const val SYMBOL_MS = TONE_MS + GAP_MS
    private val HEADER = intArrayOf(0, 15, 0, 15, 0, 15, 0, 15, 1, 14, 14, 1)

    fun crc16(data: ByteArray): Int {
        var crc = 0xFFFF
        for (b in data) {
            crc = crc xor ((b.toInt() and 0xFF) shl 8)
            repeat(8) {
                crc = if (crc and 0x8000 != 0) ((crc shl 1) xor 0x1021) and 0xFFFF else (crc shl 1) and 0xFFFF
            }
        }
        return crc
    }

    private fun goertzel(x: FloatArray, from: Int, to: Int, freq: Float, rate: Int): Float {
        val w = 2.0 * PI * freq / rate
        val c = (2.0 * cos(w)).toFloat()
        var s1 = 0f
        var s2 = 0f
        for (i in from until to) {
            val s = x[i] + c * s1 - s2
            s2 = s1
            s1 = s
        }
        return s1 * s1 + s2 * s2 - c * s1 * s2
    }

    /** Tone heard at [start]: the strongest of the 16, or -1 if out of range. */
    private fun classify(x: FloatArray, start: Int, rate: Int): Int {
        val tone = rate * TONE_MS / 1000
        val a = start + tone / 10
        val b = start + tone - tone / 10
        if (a < 0 || b > x.size) return -1
        var best = 0
        var bestE = -1f
        for (i in TONES.indices) {
            val e = goertzel(x, a, b, TONES[i], rate)
            if (e > bestE) {
                bestE = e
                best = i
            }
        }
        return best
    }

    /** One byte is two symbols: high nibble first. */
    private fun readByte(x: FloatArray, start: Int, n: Int, rate: Int, firstSymbol: Int): Int {
        var v = 0
        for (k in 0 until 2) {
            val s = classify(x, start + (firstSymbol + k) * n, rate)
            if (s < 0) return -1
            v = (v shl 4) or s
        }
        return v
    }

    private fun readFrame(x: FloatArray, start: Int, n: Int, rate: Int): ByteArray? {
        val hdr = HEADER.size
        val len = readByte(x, start, n, rate, hdr)
        if (len < 0) return null
        val covered = ByteArray(len + 1)
        covered[0] = len.toByte()
        for (i in 0 until len) {
            val b = readByte(x, start, n, rate, hdr + 2 + i * 2)
            if (b < 0) return null
            covered[i + 1] = b.toByte()
        }
        val hi = readByte(x, start, n, rate, hdr + 2 + len * 2)
        val lo = readByte(x, start, n, rate, hdr + 4 + len * 2)
        if (hi < 0 || lo < 0) return null
        return if (crc16(covered) == ((hi shl 8) or lo)) covered.copyOfRange(1, covered.size) else null
    }

    /** Finds and decodes one frame anywhere in [x] (mono samples in -1..1 at [rate] Hz). */
    fun decode(x: FloatArray, rate: Int): ByteArray? {
        val n = rate * SYMBOL_MS / 1000
        val step = maxOf(n / 8, 1)
        val minSymbols = HEADER.size + 2 + 4
        if (x.size < n * minSymbols) return null
        var start = 0
        while (start + n * minSymbols <= x.size) {
            var matched = true
            for (i in HEADER.indices) {
                if (classify(x, start + i * n, rate) != HEADER[i]) {
                    matched = false
                    break
                }
            }
            if (matched) readFrame(x, start, n, rate)?.let { return it }
            start += step
        }
        return null
    }
}

/** What the sound says: where the PC is, the one-time code and the token. */
data class PairInfo(val host: String, val port: Int, val code: String, val token: String) {
    companion object {
        /**
         * Layout: version(1) port(2) code(5) token length(1) token,
         * then 4 + IPv4 octets, or 0 + length + name.
         */
        fun parse(p: ByteArray): PairInfo? {
            if (p.size < 10 || p[0].toInt() != 2) return null
            val port = ((p[1].toInt() and 0xFF) shl 8) or (p[2].toInt() and 0xFF)
            if (port == 0) return null
            val code = (3 until 8).joinToString("") { "%02x".format(p[it].toInt() and 0xFF) }
            val tokenLen = p[8].toInt() and 0xFF
            if (tokenLen !in 1..64) return null
            // Check the whole token before creating the String: a short or damaged frame
            // must return null, not throw.
            if (p.size < 9 + tokenLen + 2) return null
            val token = String(p, 9, tokenLen, Charsets.UTF_8)
            if (token.isEmpty()) return null
            val hostAt = 9 + tokenLen
            val host = when (p[hostAt].toInt() and 0xFF) {
                4 -> if (p.size >= hostAt + 5) {
                    (hostAt + 1 until hostAt + 5).joinToString(".") { (p[it].toInt() and 0xFF).toString() }
                } else return null
                0 -> {
                    val len = p[hostAt + 1].toInt() and 0xFF
                    if (len == 0 || p.size < hostAt + 2 + len) return null
                    String(p, hostAt + 2, len, Charsets.UTF_8)
                }
                else -> return null
            }
            // A blank host or one with URL syntax makes ws:// invalid; reject it here so
            // the pairing flow never builds a bad URL.
            if (host.isBlank() || host.any { it.isWhitespace() || it in "/\\:@?#" }) return null
            return PairInfo(host, port, code, token)
        }
    }
}
