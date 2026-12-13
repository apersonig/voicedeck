package app.voicedeck.mobile

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress

/** Wake-on-LAN: a "magic packet" the PC's network card listens for while the PC sleeps. */
object WakeOnLan {
    /** "aa:bb:cc:dd:ee:ff" or "AA-BB-..." -> 6 bytes, or null if it is not a valid address. */
    fun parseMac(text: String): ByteArray? {
        val hex = text.filter { it.isLetterOrDigit() }
        if (hex.length != 12 || text.any { !it.isLetterOrDigit() && it != ':' && it != '-' && !it.isWhitespace() }) return null
        return runCatching { ByteArray(6) { hex.substring(it * 2, it * 2 + 2).toInt(16).toByte() } }.getOrNull()
    }

    /** 6 bytes of 0xFF followed by the address 16 times (102 bytes). */
    fun magicPacket(mac: ByteArray): ByteArray {
        val p = ByteArray(6 + 16 * 6)
        for (i in 0 until 6) p[i] = 0xFF.toByte()
        for (r in 0 until 16) System.arraycopy(mac, 0, p, 6 + r * 6, 6)
        return p
    }

    /** Sends the packet for every address on the local network. Returns a message for the screen. Blocks briefly. */
    fun wake(macs: List<String>): String {
        val parsed = macs.mapNotNull { parseMac(it) }
        if (parsed.isEmpty()) {
            return "No hardware address for the PC yet. Connect to it once, or type it in under Connection."
        }
        return try {
            DatagramSocket().use { socket ->
                socket.broadcast = true
                val to = InetAddress.getByName("255.255.255.255")
                for (mac in parsed) {
                    val data = magicPacket(mac)
                    for (port in intArrayOf(9, 7)) socket.send(DatagramPacket(data, data.size, to, port))
                }
            }
            "Wake signal sent. The PC needs Wake-on-LAN turned on and to be on the same network."
        } catch (e: Exception) {
            "Could not send the wake signal: ${e.message}"
        }
    }
}
