package app.voicedeck.mobile

import kotlin.math.PI
import kotlin.math.cos

/**
 * Decoder for the PC's pairing sound. Must stay identical to desktop/core/src/modem.rs:
 * 4-FSK at 1500/2000/2500/3000 Hz, 40 ms symbols, header + length + payload + CRC-16.
 * Pure Kotlin (no Android classes) so it can be tested on a laptop.
 */
object Modem {
    private val TONES = floatArrayOf(1500f, 2000f, 2500f, 3000f)
    private const val SYMBOL_MS = 40
    private val HEADER = intArrayOf(0, 3, 0, 3, 0, 3, 0, 3, 1, 2, 2, 1)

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

    /** Strongest tone in the middle 80% of the symbol starting at [start], or -1 if out of range. */
    private fun classify(x: FloatArray, start: Int, n: Int, rate: Int): Int {
        val a = start + n / 10
        val b = start + n - n / 10
        if (b > x.size) return -1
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

    private fun readByte(x: FloatArray, start: Int, n: Int, rate: Int, firstSymbol: Int): Int {
        var v = 0
        for (k in 0 until 4) {
            val s = classify(x, start + (firstSymbol + k) * n, n, rate)
            if (s < 0) return -1
            v = (v shl 2) or s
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
            val b = readByte(x, start, n, rate, hdr + 4 + i * 4)
            if (b < 0) return null
            covered[i + 1] = b.toByte()
        }
        val hi = readByte(x, start, n, rate, hdr + 4 + len * 4)
        val lo = readByte(x, start, n, rate, hdr + 8 + len * 4)
        if (hi < 0 || lo < 0) return null
        return if (crc16(covered) == ((hi shl 8) or lo)) covered.copyOfRange(1, covered.size) else null
    }

    /** Finds and decodes one frame anywhere in [x] (mono samples in -1..1 at [rate] Hz). */
    fun decode(x: FloatArray, rate: Int): ByteArray? {
        val n = rate * SYMBOL_MS / 1000
        val step = maxOf(n / 8, 1)
        val minSymbols = HEADER.size + 4 + 8
        if (x.size < n * minSymbols) return null
        var start = 0
        while (start + n * minSymbols <= x.size) {
            var matched = true
            for (i in HEADER.indices) {
                if (classify(x, start + i * n, n, rate) != HEADER[i]) {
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

/** What the sound says: where the PC is and the one-time code. */
data class PairInfo(val host: String, val port: Int, val code: String) {
    companion object {
        /** Layout: version(1) port(2) code(5), then 4 + IPv4 octets, or 0 + length + name. */
        fun parse(p: ByteArray): PairInfo? {
            if (p.size < 9 || p[0].toInt() != 1) return null
            val port = ((p[1].toInt() and 0xFF) shl 8) or (p[2].toInt() and 0xFF)
            val code = (3 until 8).joinToString("") { "%02x".format(p[it].toInt() and 0xFF) }
            val host = when (p[8].toInt()) {
                4 -> if (p.size >= 13) (9 until 13).joinToString(".") { (p[it].toInt() and 0xFF).toString() } else return null
                0 -> {
                    if (p.size < 10) return null
                    val len = p[9].toInt() and 0xFF
                    if (p.size < 10 + len) return null
                    String(p, 10, len, Charsets.UTF_8)
                }
                else -> return null
            }
            return PairInfo(host, port, code)
        }
    }
}
