package app.voicedeck.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class WakeWordsTest {
    @Test
    fun defaultsAreJarvisAndFridayWithoutHey() {
        assertEquals(listOf("jarvis", "friday"), VoiceEngine.parseWakeWords(""))
        assertEquals("\"jarvis\" or \"friday\"", VoiceEngine.quotedWakeWords("Jarvis,  Friday"))
    }

    @Test
    fun wakeListHandlesSeparatorsCaseAndDuplicates() {
        assertEquals(
            listOf("hey jarvis", "jarvis", "friday"),
            VoiceEngine.parseWakeWords(" Hey  Jarvis , jarvis; friday\nFRIDAY "),
        )
    }

    @Test
    fun splitWakeTakesBareWakeWordsAndOneBreathCommands() {
        val wakes = VoiceEngine.parseWakeWords("jarvis, friday")
        assertEquals("jarvis" to null, VoiceEngine.splitWake("jarvis", wakes))
        assertEquals("friday" to null, VoiceEngine.splitWake("friday", wakes))
        assertEquals("jarvis" to "pause", VoiceEngine.splitWake("jarvis pause", wakes))
        assertEquals("friday" to "lights off", VoiceEngine.splitWake("friday lights off", wakes))
        assertNull(VoiceEngine.splitWake("pause", wakes))
        assertNull(VoiceEngine.splitWake("jarvispause", wakes))
    }

    @Test
    fun splitWakePrefersTheLongestMatchingWakeWord() {
        val wakes = VoiceEngine.parseWakeWords("jarvis, hey jarvis")
        assertEquals("hey jarvis" to "stop", VoiceEngine.splitWake("hey jarvis stop", wakes))
        assertEquals("jarvis" to "stop", VoiceEngine.splitWake("jarvis stop", wakes))
    }
}
