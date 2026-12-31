package app.voicedeck.mobile

import android.Manifest
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

/**
 * Runs 24/7 as a foreground service: listens, forwards commands to the PC,
 * and watches the microphone so it can buzz you when it has been turned off.
 */
class ListenService : Service() {
    companion object {
        const val ACTION_START = "app.voicedeck.mobile.START"
        const val ACTION_RELOAD = "app.voicedeck.mobile.RELOAD"
        const val ACTION_STOP = "app.voicedeck.mobile.STOP"
        const val ACTION_SEND = "app.voicedeck.mobile.SEND"
        const val ACTION_TEXT = "app.voicedeck.mobile.TEXT"
        private const val EXTRA_TEXT = "text"

        fun start(ctx: Context) {
            ContextCompat.startForegroundService(
                ctx, Intent(ctx, ListenService::class.java).setAction(ACTION_START),
            )
        }

        fun reload(ctx: Context) {
            ctx.startService(Intent(ctx, ListenService::class.java).setAction(ACTION_RELOAD))
        }

        /** Sends a command (as if spoken) to the PC. Used by the agent buttons. */
        fun send(ctx: Context, text: String) {
            ctx.startService(
                Intent(ctx, ListenService::class.java).setAction(ACTION_SEND).putExtra(EXTRA_TEXT, text),
            )
        }

        /** Shares text or a link with the PC. The listening service must already be running. */
        fun sendText(ctx: Context, text: String) {
            ctx.startService(
                Intent(ctx, ListenService::class.java).setAction(ACTION_TEXT).putExtra(EXTRA_TEXT, text),
            )
        }

        fun stop(ctx: Context) {
            ctx.startService(Intent(ctx, ListenService::class.java).setAction(ACTION_STOP))
        }
    }

    private lateinit var prefs: Prefs
    private val main = Handler(Looper.getMainLooper())
    private val judge = MicJudge()
    private val policy = AlertPolicy()

    private var engine: VoiceEngine? = null
    private var link: DeskLink? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var started = false
    private var offStreak = 0

    @Volatile private var sessionId = -1
    @Volatile private var lastFrameAt = 0L
    @Volatile private var lastNonZeroAt = 0L
    @Volatile private var recorderFailing = false

    private val tick = object : Runnable {
        override fun run() {
            if (!started) return
            checkMic()
            main.postDelayed(this, 2000)
        }
    }

    override fun onCreate() {
        super.onCreate()
        prefs = Prefs(this)
        Notifier.createChannels(this)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                prefs.wantListening = false
                shutdown()
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_SEND -> {
                val text = intent.getStringExtra(EXTRA_TEXT).orEmpty()
                if (text.isNotEmpty() && link?.send(text) != true) {
                    Bus.update { it.copy(lastResult = "PC not connected") }
                }
            }
            ACTION_TEXT -> {
                val text = intent.getStringExtra(EXTRA_TEXT).orEmpty()
                if (text.isNotEmpty() && link?.sendInput(text) != true) {
                    Bus.update { it.copy(lastResult = "PC not connected") }
                }
            }
            ACTION_RELOAD -> {
                promote()
                stopPipeline()
                startPipeline()
            }
            else -> { // START, or a restart by the system (null intent)
                prefs.wantListening = true
                promote()
                startPipeline()
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        shutdown()
        super.onDestroy()
    }

    private fun hasMicPermission() =
        ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    /** Must be called within a few seconds of every start command. */
    private fun promote() {
        val note = Notifier.ongoing(this, statusLine())
        val micType = hasMicPermission()
        val preferred = if (micType) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        } else {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
        }
        try {
            ServiceCompat.startForeground(this, Notifier.ONGOING_ID, note, preferred)
            Bus.update { it.copy(micService = micType) }
        } catch (e: Exception) {
            try {
                ServiceCompat.startForeground(this, Notifier.ONGOING_ID, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
                Bus.update { it.copy(micService = false) }
            } catch (e2: Exception) {
                Bus.update { it.copy(error = "Android would not start the service: ${e2.message}") }
                Notifier.startPrompt(this, "Tap to start listening.")
                stopSelf()
            }
        }
    }

    private fun startPipeline() {
        if (started) return
        started = true
        wakeLock = (getSystemService(Context.POWER_SERVICE) as PowerManager)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "voicedeck:listen")
            .apply { setReferenceCounted(false); acquire() }
        Bus.update { it.copy(running = true, error = "", modelReady = true, stage = "Starting") }

        link = DeskLink(prefs, linkCallback).also { it.start() }

        Thread({
            val dir = try {
                ModelStore.prepare(this)
            } catch (e: Exception) {
                Bus.update { it.copy(error = "Could not prepare the speech model: ${e.message}") }
                null
            }
            main.post {
                if (!started) return@post
                if (dir == null) {
                    Bus.update { it.copy(modelReady = false, stage = "Speech model missing") }
                } else {
                    engine = VoiceEngine(dir, prefs.wake, prefs.phrases, engineCallback).also {
                        it.setPassthrough(prefs.passthrough)
                        it.setFollowUp(prefs.followUp)
                        Bus.update { st -> st.copy(passthrough = prefs.passthrough) }
                        it.start()
                    }
                }
            }
        }, "model-prep").start()

        main.post(tick)
    }

    private fun stopPipeline() {
        started = false
        main.removeCallbacks(tick)
        engine?.stop(); engine = null
        link?.stop(); link = null
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
        offStreak = 0
        sessionId = -1
        recorderFailing = false
    }

    private fun shutdown() {
        stopPipeline()
        Notifier.clearMicAlert(this)
        Bus.update { UiState() }
    }

    // ---- microphone watchdog -------------------------------------------------------------

    private fun checkMic() {
        val now = SystemClock.elapsedRealtime()
        val am = getSystemService(AudioManager::class.java)
        val sid = sessionId
        val silenced = sid != -1 && am.activeRecordingConfigurations.any {
            it.clientAudioSessionId == sid && it.isClientSilenced
        }
        val flowing = now - lastFrameAt < 2500
        val zerosMs = if (flowing) now - lastNonZeroAt else 0L

        val reason = judge.reason(
            MicJudge.Inputs(hasMicPermission(), am.isMicrophoneMute, silenced, zerosMs, recorderFailing),
        )
        offStreak = if (reason != null) offStreak + 1 else 0
        val off = offStreak >= 2 // two checks in a row, so a blip does not buzz the phone

        Bus.update {
            it.copy(
                mic = if (off) MicState.OFF else if (reason == null) MicState.OK else it.mic,
                micReason = if (off) reason.orEmpty() else "",
            )
        }

        when (policy.next(now, off, prefs.remindMinutes * 60_000L)) {
            AlertPolicy.Action.ALERT -> {
                Notifier.micAlert(this, reason ?: "The microphone is off")
                vibrate(longArrayOf(0, 500, 200, 500, 200, 500))
            }
            AlertPolicy.Action.CLEAR -> Notifier.clearMicAlert(this)
            AlertPolicy.Action.NONE -> {}
        }
        refreshOngoing()
    }

    // ---- callbacks ------------------------------------------------------------------------

    private val engineCallback = object : VoiceEngine.Callback {
        override fun onStage(text: String) = Bus.update { it.copy(stage = text) }

        override fun onWoke() = vibrate(longArrayOf(0, 40))

        override fun onHeard(text: String) = Bus.update { it.copy(lastHeard = text) }

        override fun onCommand(text: String) {
            if (link?.send(text) != true) {
                Bus.update { it.copy(lastResult = "PC not connected") }
                vibrate(longArrayOf(0, 60, 80, 60))
            }
        }

        override fun onPassthrough(on: Boolean) {
            prefs.passthrough = on
            Bus.update { it.copy(passthrough = on, lastResult = if (on) "AI passthrough on" else "AI passthrough off") }
            vibrate(if (on) longArrayOf(0, 40, 60, 40) else longArrayOf(0, 40))
        }

        override fun onWakeComputer() {
            Thread {
                val msg = WakeOnLan.wake(prefs.macList())
                Bus.update { it.copy(lastResult = msg) }
            }.start()
            vibrate(longArrayOf(0, 40))
        }

        override fun onFrame(peak: Int) {
            val now = SystemClock.elapsedRealtime()
            lastFrameAt = now
            if (peak > 0) lastNonZeroAt = now
        }

        override fun onSamples(buf: ShortArray, n: Int) = PairBridge.feed(buf, n)

        override fun onRecording(sessionId: Int) {
            this@ListenService.sessionId = sessionId
            val now = SystemClock.elapsedRealtime()
            lastFrameAt = now
            lastNonZeroAt = now
            recorderFailing = false
            Bus.update { it.copy(error = "") }
        }

        override fun onRecorderError(message: String) {
            recorderFailing = true
            Bus.update { it.copy(error = message) }
        }
    }

    private val linkCallback = object : DeskLink.Callback {
        override fun onState(state: LinkState, host: String) {
            Bus.update { it.copy(link = state, linkHost = host) }
        }

        override fun onPhrases(phrases: List<String>) {
            prefs.phrases = phrases
            engine?.setPhrases(phrases)
        }

        override fun onResult(ok: Boolean, message: String) {
            Bus.update { it.copy(lastResult = message) }
            if (!ok) vibrate(longArrayOf(0, 60, 80, 60))
            // Long answers (screen descriptions) don't fit the status line, so also show a notification.
            if (ok && message.length > 60) Notifier.agent(this@ListenService, "Screen", message)
        }

        override fun onAgent(status: String, message: String) {
            Bus.update { it.copy(agentStatus = status, agentMessage = message) }
            when (status) {
                "paused" -> {
                    vibrate(longArrayOf(0, 80, 100, 80, 100, 80))
                    Notifier.agent(this@ListenService, "Agent needs approval", message)
                }
                "failed" -> {
                    vibrate(longArrayOf(0, 60, 80, 60))
                    Notifier.agent(this@ListenService, "Agent stopped", message)
                }
                "done" -> {
                    vibrate(longArrayOf(0, 40))
                    Notifier.agent(this@ListenService, "Agent finished", message)
                }
            }
        }

        override fun onMacs(macs: List<String>) {
            // Keep any address typed in by hand and add what the PC reports.
            val merged = (prefs.macList() + macs.map { it.lowercase() }).distinct()
            prefs.macs = merged.joinToString(", ")
            Bus.update { it.copy(macs = prefs.macs) }
        }

        override fun onUpdate(message: String) {
            Notifier.agent(this@ListenService, "Update available", "$message. Get the new phone app from the PC app's Updates tab.")
        }

        override fun onNotify(title: String, message: String) {
            Bus.update { it.copy(lastResult = message) }
            Notifier.reminder(this@ListenService, title.ifEmpty { "VoiceDeck" }, message)
            vibrate(longArrayOf(0, 250, 150, 250, 150, 400))
        }

        override fun onNotice(message: String) {
            Bus.update { it.copy(lastResult = message) }
        }
    }

    // ---- helpers --------------------------------------------------------------------------

    private fun statusLine(): String {
        val s = Bus.state.value
        val mic = if (s.mic == MicState.OFF) "MIC OFF" else "Listening"
        val pc = when (s.link) {
            LinkState.CONNECTED -> "PC connected"
            LinkState.CONNECTING -> "connecting to PC"
            LinkState.OFFLINE -> "PC offline"
        }
        return "$mic · $pc"
    }

    private fun refreshOngoing() {
        getSystemService(NotificationManager::class.java)
            .notify(Notifier.ONGOING_ID, Notifier.ongoing(this, statusLine()))
    }

    @Suppress("DEPRECATION")
    private fun vibrate(pattern: LongArray) {
        val v: Vibrator = if (Build.VERSION.SDK_INT >= 31) {
            getSystemService(VibratorManager::class.java).defaultVibrator
        } else {
            getSystemService(Context.VIBRATOR_SERVICE) as Vibrator
        }
        // USAGE_ALARM so the buzz still happens in silent mode.
        val attrs = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ALARM)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build()
        v.vibrate(VibrationEffect.createWaveform(pattern, -1), attrs)
    }
}
