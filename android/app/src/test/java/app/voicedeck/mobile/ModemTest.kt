package app.voicedeck.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test

/**
 * Decodes a sound made by `desktop/core` (`cargo run --example pair_wav -- pair-golden.wav`),
 * so the Kotlin decoder and `modem.rs` cannot drift apart without a test failure.
 * Resamples to 16 kHz, the rate the phone microphone records at.
 */
class ModemTest {
    @Test
    fun decodesTheSoundMadeByTheRustEncoder() {
        val wav = javaClass.getResourceAsStream("/pair-golden.wav")!!.readBytes()
        // Our own writer: 44-byte header, mono, 16-bit, 44100 Hz.
        val pcm = wav.copyOfRange(44, wav.size)
        val seconds = pcm.size / 2f / 44100f
        assertEquals("one burst, played once", 5.42f, seconds, 0.1f)

        val x = FloatArray(pcm.size / 2) { i ->
            val lo = pcm[2 * i].toInt() and 0xFF
            val hi = pcm[2 * i + 1].toInt() shl 8
            ((hi or lo).toShort()) / 32768f
        }
        val ratio = 44100.0 / 16000.0
        val phone = FloatArray((x.size / ratio).toInt()) { i ->
            val pos = i * ratio
            val a = pos.toInt()
            val f = (pos - a).toFloat()
            x[a] * (1 - f) + x[minOf(a + 1, x.size - 1)] * f
        }

        val payload = Modem.decode(phone, 16000)
        assertNotNull("the phone must decode the PC's sound", payload)
        val info = PairInfo.parse(payload!!)
        assertEquals("100.101.102.103", info?.host)
        assertEquals(8765, info?.port)
        assertEquals(10, info?.code?.length)
    }
}
