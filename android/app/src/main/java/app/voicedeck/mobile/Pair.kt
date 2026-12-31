package app.voicedeck.mobile

import android.content.Context
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import android.os.Handler
import android.os.Looper
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

private const val RATE = 16000

/** Collects microphone audio and keeps trying to find the PC's pairing sound in the last few seconds. */
class PairListener(private val onFound: (PairInfo) -> Unit) {
    // 25 s: the longest possible call (60-byte host name) is about 17 s, and it plays once.
    private val keep = RATE * 25
    private val ring = FloatArray(keep)
    private var filled = 0
    private var sinceTry = 0
    private val busy = AtomicBoolean(false)
    @Volatile private var done = false
    private val pool = Executors.newSingleThreadExecutor()

    fun feed(buf: ShortArray, n: Int) {
        if (done) return
        synchronized(ring) {
            val m = minOf(n, keep)
            System.arraycopy(ring, m, ring, 0, keep - m)
            for (i in 0 until m) ring[keep - m + i] = buf[n - m + i] / 32768f
            filled = minOf(filled + m, keep)
            sinceTry += n
        }
        if (sinceTry >= RATE && filled >= RATE * 2 && busy.compareAndSet(false, true)) {
            sinceTry = 0
            val snapshot = synchronized(ring) { ring.copyOfRange(keep - filled, keep) }
            // Decode off the audio thread so speech recognition is never stalled.
            pool.execute {
                try {
                    val info = Modem.decode(snapshot, RATE)?.let { PairInfo.parse(it) }
                    if (info != null && !done) {
                        done = true
                        onFound(info)
                    }
                } finally {
                    busy.set(false)
                }
            }
        }
    }

    fun close() {
        done = true
        pool.shutdownNow()
    }
}

/**
 * Pairing flow: listen for the sound, redeem its one-time code, and save the phone's own token
 * from the PC's reply. If the listening service is running it already owns the microphone, so
 * its audio is reused; otherwise a short-lived recorder is opened here.
 */
object PairBridge {
    @Volatile private var listener: PairListener? = null
    private var recorder: Thread? = null
    private var generation = 0
    private val main = Handler(Looper.getMainLooper())

    fun feed(buf: ShortArray, n: Int) {
        listener?.feed(buf, n)
    }

    fun start(ctx: Context) {
        val app = ctx.applicationContext
        stop()
        val gen = ++generation
        Bus.update { it.copy(pairStatus = "Listening for the pairing sound. Press the button in the PC app now.") }
        listener = PairListener { info -> main.post { found(app, info) } }
        if (!Bus.state.value.running) startRecorder()
        main.postDelayed({
            if (gen == generation && listener != null) {
                stop()
                Bus.update { it.copy(pairStatus = "No pairing sound heard. Update both apps (the tones changed), turn the PC volume up and try again.") }
            }
        }, 90_000)
    }

    private fun stop() {
        listener?.close()
        listener = null
        recorder?.interrupt()
        recorder = null
    }

    private fun startRecorder() {
        recorder = Thread({
            var rec: AudioRecord? = null
            try {
                val min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
                rec = AudioRecord(
                    MediaRecorder.AudioSource.MIC, RATE, AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT, maxOf(min, RATE / 2) * 2,
                )
                check(rec.state == AudioRecord.STATE_INITIALIZED) { "microphone not available" }
                rec.startRecording()
                val buf = ShortArray(RATE / 10)
                while (listener != null && !Thread.currentThread().isInterrupted) {
                    val n = rec.read(buf, 0, buf.size)
                    if (n < 0) break
                    if (n > 0) listener?.feed(buf, n)
                }
            } catch (e: Exception) {
                Bus.update { it.copy(pairStatus = "Could not use the microphone: ${e.message}") }
            } finally {
                try { rec?.stop() } catch (_: Exception) {}
                rec?.release()
            }
        }, "pair-recorder").also { it.start() }
    }

    private fun found(ctx: Context, info: PairInfo) {
        stop()
        Bus.update { it.copy(pairStatus = "Heard ${info.host}. Pairing...") }
        // The token in the sound is only a placeholder. Save nothing until the PC sends this
        // phone's own token in the reply, so a failed network step leaves no bad peer behind.
        redeem(ctx, info)
    }

    private fun redeem(ctx: Context, info: PairInfo) {
        val client = OkHttpClient.Builder().connectTimeout(8, TimeUnit.SECONDS).build()
        fun finish(status: String) {
            Bus.update { it.copy(pairStatus = status) }
            client.dispatcher.executorService.shutdown()
        }
        // PairInfo.parse rejects bad hosts, but keep a bad URL from crashing the app anyway.
        val request = try {
            Request.Builder().url("ws://${info.host}:${info.port}").build()
        } catch (e: Exception) {
            finish("Heard ${info.host}, but its address is not valid: ${e.message}")
            return
        }
        client.newWebSocket(
            request,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    webSocket.send(
                        JSONObject()
                            .put("type", "pair")
                            .put("code", info.code)
                            .put("device", Build.MODEL)
                            .put("device_id", Prefs(ctx).deviceId)
                            .toString(),
                    )
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    val v = runCatching { JSONObject(text) }.getOrNull() ?: return
                    when (v.optString("type")) {
                        "paired" -> {
                            val own = v.optString("token")
                            if (own.isEmpty()) {
                                webSocket.close(1000, null)
                                finish("Heard ${info.host}, but the PC sent no token. Update both apps and try again.")
                                return
                            }
                            Prefs(ctx).addPeer(info.host, own, info.port)
                            webSocket.close(1000, null)
                            if (Bus.state.value.running) ListenService.reload(ctx)
                            finish("Paired with ${info.host} (${v.optString("os")})")
                        }
                        "error" -> {
                            webSocket.close(1000, null)
                            finish("Heard ${info.host}, but the PC did not confirm: ${v.optString("message")}.")
                        }
                    }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    finish("Heard ${info.host}, but could not reach ${info.host}:${info.port}. Is Tailscale on for both devices?")
                }
            },
        )
    }
}
