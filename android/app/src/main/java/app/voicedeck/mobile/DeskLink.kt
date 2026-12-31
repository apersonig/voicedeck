package app.voicedeck.mobile

import android.os.Build
import android.os.Handler
import android.os.Looper
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/**
 * WebSocket link to the desktop app. Tries each configured host in turn, so with one
 * Tailscale name for Windows and one for macOS it finds whichever OS is booted.
 */
class DeskLink(private val prefs: Prefs, private val cb: Callback) {
    interface Callback {
        fun onState(state: LinkState, host: String)
        fun onPhrases(phrases: List<String>)
        /** Outcome of a command that was sent. */
        fun onResult(ok: Boolean, message: String)

        /** Progress of a screen-agent task, pushed by the PC. */
        fun onAgent(status: String, message: String)

        /** Hardware addresses of the PC, used to wake it. */
        fun onMacs(macs: List<String>)

        /** A newer version was found by the PC. */
        fun onUpdate(message: String)

        /** A timer or reminder finished on the PC. */
        fun onNotify(title: String, message: String)

        /** Connection-level information (wrong token, nothing configured). Must not buzz the phone. */
        fun onNotice(message: String)
    }

    private val client = OkHttpClient.Builder()
        .connectTimeout(4, TimeUnit.SECONDS)
        .pingInterval(20, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .build()
    private val handler = Handler(Looper.getMainLooper())

    @Volatile private var running = false
    @Volatile private var ready = false
    private var socket: WebSocket? = null
    private var hostIndex = 0
    private var backoffMs = 1000L
    private var nextId = 1

    fun start() {
        running = true
        connect()
    }

    fun stop() {
        running = false
        ready = false
        handler.removeCallbacksAndMessages(null)
        socket?.close(1000, null)
        socket = null
        client.dispatcher.executorService.shutdown()
    }

    /** Returns false when the PC is not connected, so the caller can tell the user. */
    fun send(text: String): Boolean {
        if (!ready) return false
        val msg = JSONObject().put("type", "command").put("id", nextId++).put("text", text)
        return socket?.send(msg.toString()) == true
    }

    /** Shares text or a link to the PC, which types it into the active window. */
    fun sendInput(text: String): Boolean {
        if (!ready) return false
        val msg = JSONObject().put("type", "input").put("id", nextId++).put("text", text)
        return socket?.send(msg.toString()) == true
    }

    private fun connect() {
        if (!running) return
        val hosts = prefs.hostList()
        if (hosts.isEmpty()) {
            cb.onState(LinkState.OFFLINE, "")
            cb.onNotice("Pair with the PC or set its host and token first")
            schedule()
            return
        }
        val host = hosts[hostIndex % hosts.size]
        val token = prefs.tokenFor(host)
        if (token.isEmpty()) {
            cb.onState(LinkState.OFFLINE, "")
            cb.onNotice("No token for $host. Pair with it or enter one.")
            hostIndex++
            schedule()
            return
        }
        cb.onState(LinkState.CONNECTING, host)
        val request = Request.Builder().url("ws://$host:${prefs.portFor(host)}").build()
        socket = client.newWebSocket(request, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                val hello = JSONObject()
                    .put("type", "hello")
                    .put("token", token)
                    .put("device", Build.MODEL)
                    .put("device_id", prefs.deviceId)
                webSocket.send(hello.toString())
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                val v = runCatching { JSONObject(text) }.getOrNull() ?: return
                when (v.optString("type")) {
                    "welcome" -> {
                        ready = true
                        backoffMs = 1000
                        cb.onState(LinkState.CONNECTED, "$host (${v.optString("os")})")
                        val arr = v.optJSONArray("phrases")
                        if (arr != null) cb.onPhrases(List(arr.length()) { arr.getString(it) })
                        val m = v.optJSONArray("macs")
                        if (m != null && m.length() > 0) cb.onMacs(List(m.length()) { m.getString(it) })
                    }
                    "update" -> cb.onUpdate(v.optString("message"))
                    "notify" -> cb.onNotify(v.optString("title"), v.optString("message"))
                    "agent" -> cb.onAgent(v.optString("status"), v.optString("message"))
                    "result" -> cb.onResult(v.optBoolean("ok"), v.optString("message"))
                    "error" -> cb.onNotice("PC refused the connection: ${v.optString("message")}")
                }
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = dropped(webSocket)

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = dropped(webSocket)
        })
    }

    private fun dropped(sock: WebSocket) {
        if (sock !== socket) return
        ready = false
        socket = null
        cb.onState(LinkState.OFFLINE, "")
        hostIndex++
        schedule()
    }

    private fun schedule() {
        if (!running) return
        handler.postDelayed({ connect() }, backoffMs)
        backoffMs = minOf(backoffMs * 2, 15000)
    }
}
