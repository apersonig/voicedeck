package app.voicedeck.mobile

import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.SystemClock
import org.json.JSONArray
import org.json.JSONObject
import org.vosk.LibVosk
import org.vosk.LogLevel
import org.vosk.Model
import org.vosk.Recognizer
import java.io.File
import kotlin.math.abs

/**
 * Offline listening loop: wake word, then one command.
 *
 * Both stages use Vosk with a restricted grammar, so only the wake words and the
 * known command phrases can ever be recognised. Audio never leaves the phone;
 * only the recognised text is sent to the PC.
 */
class VoiceEngine(
    private val modelDir: File,
    wakeSetting: String,
    initialPhrases: List<String>,
    private val cb: Callback,
) {
    interface Callback {
        fun onStage(text: String)
        fun onWoke()
        fun onHeard(text: String)
        fun onCommand(text: String)
        fun onPassthrough(on: Boolean)
        fun onWakeComputer()
        fun onFrame(peak: Int)
        fun onSamples(buf: ShortArray, n: Int)
        fun onRecording(sessionId: Int)
        fun onRecorderError(message: String)
    }

    private val wakes = parseWakeWords(wakeSetting)
    private val waiting = "Waiting for ${quotedWakeWords(wakeSetting)}"

    @Volatile private var phrases: List<String> = initialPhrases.ifEmpty { DEFAULT_PHRASES }
    @Volatile private var dirty = false
    /** While on, anything said after the wake word goes to the screen agent as a task. */
    @Volatile private var passthrough = false
    /** After a command, keep the command grammar open for a few seconds. */
    @Volatile private var followUp = false
    @Volatile private var running = false
    private var thread: Thread? = null

    fun start() {
        running = true
        thread = Thread({ loop() }, "voice-engine").also { it.start() }
    }

    fun stop() {
        running = false
        thread?.interrupt()
        thread = null
    }

    fun setPassthrough(on: Boolean) {
        passthrough = on
    }

    fun setFollowUp(on: Boolean) {
        followUp = on
    }

    fun setPhrases(p: List<String>) {
        if (p.isEmpty()) return
        phrases = p
        dirty = true
    }

    private fun loop() {
        var model: Model? = null
        try {
            LibVosk.setLogLevel(LogLevel.WARNINGS)
            cb.onStage("Loading speech model")
            model = Model(modelDir.absolutePath)
            while (running) {
                openAndCapture(model)
                if (running) Thread.sleep(3000)
            }
        } catch (_: InterruptedException) {
            // stopping
        } catch (t: Throwable) {
            cb.onRecorderError("Speech engine failed: ${t.message}")
        } finally {
            model?.close()
        }
    }

    private fun openAndCapture(model: Model) {
        var rec: AudioRecord? = null
        try {
            val minBuf = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
            rec = AudioRecord(
                MediaRecorder.AudioSource.VOICE_RECOGNITION,
                RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
                maxOf(minBuf, RATE / 2) * 2,
            )
            check(rec.state == AudioRecord.STATE_INITIALIZED) { "microphone not available" }
            rec.startRecording()
            check(rec.recordingState == AudioRecord.RECORDSTATE_RECORDING) { "microphone did not start" }
            cb.onRecording(rec.audioSessionId)
            capture(rec, model)
        } catch (e: InterruptedException) {
            throw e
        } catch (e: Exception) {
            cb.onRecorderError(e.message ?: "microphone unavailable")
        } finally {
            try { rec?.stop() } catch (_: Exception) {}
            rec?.release()
        }
    }

    private fun capture(rec: AudioRecord, model: Model) {
        var wakeRec = Recognizer(model, RATE.toFloat(), wakeGrammar())
        var cmdRec = Recognizer(model, RATE.toFloat(), commandGrammar())
        var listening = false
        var follow = false // true while the 5-second follow-up window is open
        var dictRec: Recognizer? = null // free speech, used only to take down an agent task
        var dictating = false
        var dictPrefix = "agent" // what to put in front of the dictated words
        var deadline = 0L
        val buf = ShortArray(RATE / 10) // 100 ms
        cb.onStage(waiting)

        fun beginDictation(now: Long, prefix: String = "agent") {
            dictPrefix = prefix
            dictRec?.close()
            dictRec = Recognizer(model, RATE.toFloat())
            dictating = true
            listening = false
            deadline = now + DICTATE_MS
            cb.onWoke()
            cb.onStage(
                when (prefix) {
                    "kill" -> "Say who to kill"
                    "timer" -> "Say the timer, for example ten minutes"
                    else -> "Say the task for the agent"
                },
            )
        }

        fun endDictation() {
            dictating = false
            dictRec?.close()
            dictRec = null
            wakeRec.reset()
            cb.onStage(waiting)
        }

        /** Handles a recognised phrase. Returns true if it started dictation. */
        fun route(text: String, now: Long): Boolean {
            when (text) {
                in ENABLE -> { passthrough = true; cb.onPassthrough(true) }
                in DISABLE -> { passthrough = false; cb.onPassthrough(false) }
                WAKE_PC -> cb.onWakeComputer()
                "agent" -> { beginDictation(now); return true }
                "kill" -> { beginDictation(now, "kill"); return true }
                "timer" -> { beginDictation(now, "timer"); return true }
                else -> cb.onCommand(text)
            }
            return false
        }

        try {
            while (running) {
                val n = rec.read(buf, 0, buf.size)
                if (n < 0) {
                    cb.onRecorderError("Audio read error $n")
                    return
                }
                if (n == 0) continue
                cb.onFrame(peak(buf, n))
                cb.onSamples(buf, n)

                if (dirty) {
                    dirty = false
                    wakeRec.close(); cmdRec.close()
                    wakeRec = Recognizer(model, RATE.toFloat(), wakeGrammar())
                    cmdRec = Recognizer(model, RATE.toFloat(), commandGrammar())
                }

                val now = SystemClock.elapsedRealtime()
                if (dictating) {
                    val d = dictRec!!
                    var task = ""
                    if (d.acceptWaveForm(buf, n)) {
                        task = clean(JSONObject(d.result).optString("text"))
                    } else if (now > deadline) {
                        task = clean(JSONObject(d.finalResult).optString("text"))
                    }
                    if (task.isNotEmpty()) {
                        cb.onHeard(task)
                        if (dictPrefix == "kill") {
                            cb.onCommand("kill $task")
                        } else if (dictPrefix == "timer") {
                            cb.onCommand("timer $task")
                        } else if (passthrough && (task in CONTROL || task.startsWith("kill "))) {
                            route(task, now) // "stop agent", "approve", "kill ..." still act as commands
                        } else {
                            cb.onCommand("agent $task")
                        }
                        endDictation()
                    } else if (now > deadline) {
                        endDictation()
                    }
                } else if (!listening) {
                    if (wakeRec.acceptWaveForm(buf, n)) {
                        val t = clean(JSONObject(wakeRec.result).optString("text"))
                        if (t.isNotEmpty()) {
                            cb.onHeard(t)
                            val call = splitWake(t, wakes)
                            val wake = call?.first
                            val cmd = call?.second
                            if (wake != null) {
                                if (cmd == null) {
                                    if (passthrough) {
                                        beginDictation(now)
                                    } else {
                                        listening = true
                                        follow = followUp
                                        deadline = now + COMMAND_WINDOW_MS
                                        cmdRec.reset()
                                        cb.onWoke()
                                        cb.onStage("Listening for a command")
                                    }
                                } else if (!route(cmd, now) && followUp && cmd != "stop") {
                                    // The wake word and the command came together; keep the
                                    // follow-up window open so the next command can skip it.
                                    listening = true
                                    follow = true
                                    deadline = now + FOLLOW_MS
                                    cmdRec.reset()
                                    cb.onStage("Listening for another command")
                                }
                            }
                        }
                    }
                } else {
                    var heard = ""
                    if (cmdRec.acceptWaveForm(buf, n)) {
                        heard = clean(JSONObject(cmdRec.result).optString("text"))
                    }
                    if (heard.isNotEmpty()) {
                        cb.onHeard(heard)
                        listening = false
                        if (route(heard, now)) {
                            follow = false // dictation takes over
                        } else if (follow && followUp && heard != "stop") {
                            // Follow-up: another command, no wake word, with a fresh 5-second window.
                            listening = true
                            deadline = now + FOLLOW_MS
                            cmdRec.reset()
                            cb.onStage("Listening for another command")
                        } else {
                            follow = false
                            wakeRec.reset()
                            cb.onStage(waiting)
                        }
                    } else if (now > deadline) {
                        listening = false
                        follow = false
                        wakeRec.reset()
                        cb.onStage(waiting)
                    }
                }
            }
        } finally {
            wakeRec.close()
            cmdRec.close()
            dictRec?.close()
        }
    }

    private fun wakeGrammar(): String {
        val list = ArrayList<String>()
        val commands = phrases + LOCAL
        for (wake in wakes) {
            list += wake
            commands.forEach { list += "$wake $it" }
        }
        list += "[unk]"
        return JSONArray(list).toString()
    }

    private fun commandGrammar(): String = JSONArray(phrases + LOCAL + "[unk]").toString()

    private fun clean(s: String) = s.replace("[unk]", " ").trim().replace(Regex("\\s+"), " ")

    private fun peak(b: ShortArray, n: Int): Int {
        var p = 0
        for (i in 0 until n) p = maxOf(p, abs(b[i].toInt()))
        return p
    }

    companion object {
        const val RATE = 16000
        const val COMMAND_WINDOW_MS = 6000L
        const val FOLLOW_MS = 5000L
        const val DICTATE_MS = 15000L

        /** Wake words used until the phone has its own list. No "hey" is needed in front. */
        val DEFAULT_WAKE_WORDS = listOf("jarvis", "friday")
        val DEFAULT_WAKE_SETTING = DEFAULT_WAKE_WORDS.joinToString(", ")

        /** Splits "jarvis, friday" into lower-case wake words. Empty input gives the defaults. */
        fun parseWakeWords(raw: String): List<String> =
            raw.split(',', ';', '\n')
                .map { it.trim().lowercase().replace(Regex("\\s+"), " ") }
                .filter { it.isNotEmpty() }
                .distinct()
                .ifEmpty { DEFAULT_WAKE_WORDS }

        /** Screen text for the wake words, for example "jarvis" or "friday". */
        fun quotedWakeWords(raw: String): String =
            parseWakeWords(raw).joinToString(" or ") { "\"$it\"" }

        /**
         * If [text] starts with one of [wakes], returns the wake word and the command said with it.
         * The command is null when only the wake word was said. Returns null when none matched.
         * The longest wake word is tried first, so "hey jarvis" wins over "jarvis" when both are set.
         */
        fun splitWake(text: String, wakes: List<String>): Pair<String, String?>? {
            val wake = wakes.sortedByDescending { it.length }
                .firstOrNull { text == it || text.startsWith("$it ") } ?: return null
            return if (text == wake) wake to null else wake to text.removePrefix("$wake ")
        }
        // The speech model's word list has no "passthrough", so a phrase containing it could never be
        // recognised. These use ordinary words; the spoken "passthrough" sounds like "pass through".
        val ENABLE = listOf("enable ai pass through", "ai mode on")
        val DISABLE = listOf("disable ai pass through", "ai mode off")
        const val WAKE_PC = "wake computer"

        /** Handled on the phone, never sent to the PC. */
        val LOCAL = ENABLE + DISABLE + WAKE_PC

        /** Phrases that keep working as plain commands while passthrough is on. */
        private val CONTROL = DISABLE.toSet() + setOf("stop agent", "cancel agent", "approve", "reject")

        /** Used until the PC has sent its own list. Mirrors the desktop's built-ins. */
        val DEFAULT_PHRASES = listOf(
            "play", "pause", "resume", "play pause", "next", "next track", "skip",
            "previous", "previous track", "go back", "next song", "previous song",
            "volume up", "louder", "volume down", "quieter", "sound up", "sound down",
            "turn it up", "turn it down", "mute", "unmute", "lock", "lock screen", "screen off",
            "sleep computer", "show desktop", "screenshot", "close all windows",
            "load model", "unload model", "model off", "stop agent", "cancel agent", "stop",
            "describe screen", "what is on screen", "kill this guy", "what time is it",
            "tell me the time", "what is the date", "what day is it",
            "volume up a bit", "volume down a bit", "volume zero",
            "volume ten", "volume twenty", "volume thirty", "volume forty", "volume fifty",
            "volume sixty", "volume seventy", "volume eighty", "volume ninety",
            "volume one hundred", "lights on", "lights off", "lights brighter",
            "lights dimmer", "lights red", "lights orange", "lights yellow",
            "lights green", "lights cyan", "lights blue", "lights purple", "lights pink",
            "lights warm", "lights white", "lights cool", "approve", "reject", "agent",
            "kill", "timer",
        )
    }
}
